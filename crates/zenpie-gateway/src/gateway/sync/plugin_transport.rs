use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Map, Value, json};
use zenpie_api::{SyncBackendUiHints, SyncTestResult};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_x::sync::{
    ConflictEntry, ConflictResolution, FileStatus, SyncConfig, SyncConflictPolicy, SyncError,
    SyncManifest, ThreeWayPlan, is_hard_excluded, parse_repo_slug, sha256_hex,
};

use crate::gateway::Shared;
use crate::gateway::tools_reflect::active_tools_plugins;

const PROBE_BUDGET: Duration = Duration::from_secs(5);
const NETWORK_BUDGET: Duration = Duration::from_secs(60);
const CACHE_BUDGET: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SyncBackendPlugin {
    pub(super) plugin_id: String,
    pub(super) label: String,
    pub(super) normalize_target: bool,
    pub(super) plan_merge: bool,
    pub(super) ui_hints: Option<SyncBackendUiHints>,
}

fn opt_trimmed(val: &Value, key: &str) -> Option<String> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NormalizedSyncTarget {
    pub(super) owner: String,
    pub(super) repo: String,
    pub(super) slug: String,
    pub(super) remote_url: String,
    pub(super) branch: String,
}

async fn invoke_sync_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let call_ctx = s.call_ctx_for_scope(
        budget,
        zenpie_x::proxy::ProxyScope::GitSync {
            plugin_id: Some(plugin_id),
        },
    );
    crate::gateway::tools_reflect::invoke_ui_action(
        s,
        Slot::Tools,
        plugin_id,
        "default",
        call,
        &call_ctx,
    )
    .await
}

async fn probe_sync_backend_info(s: &Shared, plugin_id: &str) -> Result<Value, PluginError> {
    let payload = zenpie_x::json::to_vec(&json!({
        "module": "default",
        "call": {"action": "sync-backend-info"},
    }))
    .unwrap_or_default();
    s.loader
        .call_cached_metadata(
            plugin_id,
            &CallContext::host().with_budget(PROBE_BUDGET),
            "ui-decl",
            "invoke-action",
            &payload,
        )
        .await
        .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))
}

fn map_plugin_err(err: PluginError) -> SyncError {
    match err.code {
        ErrorCode::InvalidInput => SyncError::Invalid(err.message),
        ErrorCode::CapabilityDenied => SyncError::ExcludedPath(err.message),
        _ => SyncError::RemoteTransport(err.message),
    }
}

pub(super) async fn discover_sync_backend(s: &Shared) -> Option<SyncBackendPlugin> {
    let candidates = active_tools_plugins(s);
    let infos = s.plugin_infos();
    for plugin_id in candidates {
        let Ok(val) = probe_sync_backend_info(s, &plugin_id).await else {
            continue;
        };
        if val.get("capability").and_then(Value::as_str) != Some("remote-sync") {
            continue;
        }
        let manifest_name = infos
            .iter()
            .find(|i| i.id == plugin_id)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| plugin_id.clone());
        let label = val
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .unwrap_or(manifest_name);
        let normalize_target = val
            .get("normalize_target")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let plan_merge = val
            .get("plan_merge")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ui_hints = SyncBackendUiHints {
            dialog_title: opt_trimmed(&val, "dialog_title"),
            dialog_description: opt_trimmed(&val, "dialog_description"),
            owner_label: opt_trimmed(&val, "owner_label"),
            owner_placeholder: opt_trimmed(&val, "owner_placeholder"),
            repo_label: opt_trimmed(&val, "repo_label"),
            repo_placeholder: opt_trimmed(&val, "repo_placeholder"),
            target_label: opt_trimmed(&val, "target_label"),
            target_placeholder: opt_trimmed(&val, "target_placeholder"),
            token_label: opt_trimmed(&val, "token_label"),
            token_placeholder: opt_trimmed(&val, "token_placeholder"),
            supports_owner_repo: val
                .get("supports_owner_repo")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        };
        let has_any_hint = ui_hints.dialog_title.is_some()
            || ui_hints.dialog_description.is_some()
            || ui_hints.owner_label.is_some()
            || ui_hints.repo_label.is_some()
            || ui_hints.target_label.is_some()
            || ui_hints.token_label.is_some();
        return Some(SyncBackendPlugin {
            plugin_id,
            label,
            normalize_target,
            plan_merge,
            ui_hints: has_any_hint.then_some(ui_hints),
        });
    }
    None
}

pub(super) async fn require_sync_backend(s: &Shared) -> Result<SyncBackendPlugin, SyncError> {
    discover_sync_backend(s)
        .await
        .ok_or(SyncError::PluginNotInstalled)
}

fn default_branch_or(branch: &str) -> String {
    let trimmed = branch.trim();
    if trimmed.is_empty() {
        "main".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(super) async fn normalize_target(
    s: &Shared,
    backend: &SyncBackendPlugin,
    target: &str,
    branch: &str,
) -> Result<NormalizedSyncTarget, SyncError> {
    let eff_target = target.trim();
    let eff_branch = default_branch_or(branch);
    if !backend.normalize_target {
        let (owner, repo) = parse_repo_slug(eff_target).unwrap_or_default();
        let slug = if owner.is_empty() {
            eff_target.to_string()
        } else {
            format!("{owner}/{repo}")
        };
        return Ok(NormalizedSyncTarget {
            owner,
            repo,
            slug,
            remote_url: eff_target.to_string(),
            branch: eff_branch,
        });
    }
    let val = invoke_sync_action(
        s,
        &backend.plugin_id,
        json!({
            "action": "sync-normalize-target",
            "target": eff_target,
            "branch": eff_branch,
        }),
        PROBE_BUDGET,
    )
    .await
    .map_err(map_plugin_err)?;
    Ok(NormalizedSyncTarget {
        owner: val
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        repo: val
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        slug: val
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or(eff_target)
            .to_string(),
        remote_url: val
            .get("remote_url")
            .and_then(Value::as_str)
            .unwrap_or(eff_target)
            .to_string(),
        branch: val
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or(&eff_branch)
            .to_string(),
    })
}

pub(super) async fn test_connection(
    s: &Shared,
    backend: &SyncBackendPlugin,
    target: &str,
    branch: &str,
    token: Option<&str>,
) -> Result<SyncTestResult, SyncError> {
    let target = normalize_target(s, backend, target, branch).await?;
    let mut call = json!({
        "action": "sync-remote-check",
        "target": target.remote_url,
        "branch": target.branch,
    });
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        call["token"] = json!(tok.trim());
    }
    let val = invoke_sync_action(s, &backend.plugin_id, call, NETWORK_BUDGET)
        .await
        .map_err(map_plugin_err)?;
    Ok(SyncTestResult {
        ok: val.get("ok").and_then(Value::as_bool).unwrap_or(true),
        plugin_id: backend.plugin_id.clone(),
        slug: val
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or(&target.slug)
            .to_string(),
        branch: val
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or(&target.branch)
            .to_string(),
        private: val.get("private").and_then(Value::as_bool).unwrap_or(true),
        head_commit: val
            .get("head_commit")
            .and_then(Value::as_str)
            .map(str::to_string),
        message: val
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("连接成功")
            .to_string(),
    })
}

pub(super) async fn fetch_head(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
) -> Result<Option<String>, SyncError> {
    let mut call = json!({
        "action": "sync-remote-fetch",
        "target": cfg.remote_url.trim(),
        "branch": default_branch_or(&cfg.branch),
    });
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        call["token"] = json!(tok.trim());
    }
    let val = invoke_sync_action(s, &backend.plugin_id, call, NETWORK_BUDGET)
        .await
        .map_err(map_plugin_err)?;
    Ok(val
        .get("commit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string))
}

pub(super) async fn read_tree(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
    commit_hash: &str,
    cache_only: bool,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut call = json!({
        "action": "sync-remote-read-tree",
        "target": cfg.remote_url.trim(),
        "branch": default_branch_or(&cfg.branch),
        "commit": commit_hash,
        "cache_only": cache_only,
    });
    if !cache_only && let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        call["token"] = json!(tok.trim());
    }
    let budget = if cache_only {
        CACHE_BUDGET
    } else {
        NETWORK_BUDGET
    };
    let val = invoke_sync_action(s, &backend.plugin_id, call, budget)
        .await
        .map_err(map_plugin_err)?;
    let mut out = BTreeMap::new();
    let Some(obj) = val.get("files").and_then(Value::as_object) else {
        return Ok(out);
    };
    for (rel, b64_val) in obj {
        if rel == ".gitignore" || is_hard_excluded(rel) {
            continue;
        }
        let Some(b64_str) = b64_val.as_str() else {
            continue;
        };
        let bytes = BASE64
            .decode(b64_str.trim())
            .map_err(|e| SyncError::Invalid(format!("解码远端文件 `{rel}` Base64 失败：{e}")))?;
        out.insert(rel.clone(), bytes);
    }
    Ok(out)
}

pub(super) async fn commit_and_push(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
    base_commit: Option<&str>,
    files: &BTreeMap<String, Vec<u8>>,
    commit_message: &str,
) -> Result<String, SyncError> {
    let mut encoded = serde_json::Map::with_capacity(files.len());
    for (rel, bytes) in files {
        if rel != ".gitignore" && is_hard_excluded(rel) {
            return Err(SyncError::ExcludedPath(rel.clone()));
        }
        encoded.insert(rel.clone(), Value::String(BASE64.encode(bytes)));
    }
    let mut call = json!({
        "action": "sync-remote-commit-push",
        "target": cfg.remote_url.trim(),
        "branch": default_branch_or(&cfg.branch),
        "base_commit": base_commit,
        "files": Value::Object(encoded),
        "message": commit_message,
    });
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        call["token"] = json!(tok.trim());
    }
    let val = invoke_sync_action(s, &backend.plugin_id, call, NETWORK_BUDGET)
        .await
        .map_err(map_plugin_err)?;
    if val
        .get("non_fast_forward")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(SyncError::NonFastForward);
    }
    val.get("commit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .ok_or_else(|| SyncError::RemoteTransport("同步插件未返回提交后的 commit SHA".into()))
}

fn preview_bytes_redacted(path: &str, bytes: Option<&Vec<u8>>) -> String {
    if path.starts_with("secrets/") {
        return "<已加密凭据信封（不展示明文）>".into();
    }
    let Some(b) = bytes else {
        return "<已删除 / 不存在>".into();
    };
    let text = String::from_utf8_lossy(b);
    if text.len() <= 512 {
        text.into_owned()
    } else {
        let mut end = 512;
        while !text.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}…（共 {} 字节）", &text[..end], b.len())
    }
}

fn json_schema_version(bytes: &[u8]) -> Option<u64> {
    let Value::Object(obj) = zenpie_x::json::from_slice::<Value>(bytes).ok()? else {
        return None;
    };
    Some(
        obj.get("schema_version")
            .and_then(Value::as_u64)
            .unwrap_or(1),
    )
}

pub(super) struct MergeInputs<'a> {
    pub(super) base_hashes: &'a BTreeMap<String, String>,
    pub(super) local_files: &'a BTreeMap<String, Vec<u8>>,
    pub(super) remote_files: &'a BTreeMap<String, Vec<u8>>,
    pub(super) resolutions: &'a BTreeMap<String, ConflictResolution>,
    pub(super) policy: SyncConflictPolicy,
    pub(super) local_updated_at: &'a BTreeMap<String, u64>,
    pub(super) remote_manifest: Option<&'a SyncManifest>,
}

pub(super) async fn plan_merge(
    s: &Shared,
    backend: Option<&SyncBackendPlugin>,
    input: MergeInputs<'_>,
) -> Result<(ThreeWayPlan, BTreeMap<String, ConflictResolution>), SyncError> {
    let Some(b) = backend.filter(|b| b.plan_merge) else {
        return Err(SyncError::PluginNotInstalled);
    };

    let mut all_keys: BTreeSet<String> = input.base_hashes.keys().cloned().collect();
    all_keys.extend(input.local_files.keys().cloned());
    all_keys.extend(input.remote_files.keys().cloned());
    let local_hashes: BTreeMap<String, String> = input
        .local_files
        .iter()
        .map(|(k, v)| (k.clone(), sha256_hex(v)))
        .collect();
    let remote_hashes: BTreeMap<String, String> = input
        .remote_files
        .iter()
        .map(|(k, v)| (k.clone(), sha256_hex(v)))
        .collect();
    let remote_default_ts = input.remote_manifest.map(|m| m.updated_at).unwrap_or(0);
    let mut local_ts = Map::new();
    let mut remote_ts = Map::new();
    for k in &all_keys {
        let mut l = input.local_updated_at.get(k).copied().unwrap_or(0);
        let has_remote_ts = input
            .remote_manifest
            .is_some_and(|m| m.file_updated_at.contains_key(k));
        let mut r = input
            .remote_manifest
            .and_then(|m| m.file_updated_at.get(k).copied())
            .unwrap_or(remote_default_ts);
        if input.policy == SyncConflictPolicy::LatestWins {
            let local_ver = input
                .local_files
                .get(k)
                .and_then(|b| json_schema_version(b));
            let remote_ver = input
                .remote_files
                .get(k)
                .and_then(|b| json_schema_version(b));
            match (local_ver, remote_ver) {
                (Some(lv), Some(rv)) if lv > rv => {
                    l = l.max(r).saturating_add(1);
                }
                (Some(lv), Some(rv)) if rv > lv => {
                    r = r.max(l).saturating_add(1);
                }
                _ if l == r && (l > 0 || input.local_files.contains_key(k)) => {
                    l = l.saturating_add(1);
                }
                _ => {}
            }
        }
        if l > 0 || input.local_updated_at.contains_key(k) {
            local_ts.insert(k.clone(), json!(l));
        }
        if r > 0 || has_remote_ts {
            remote_ts.insert(k.clone(), json!(r));
        }
    }
    let res_json: Map<String, Value> = input
        .resolutions
        .iter()
        .map(|(k, r)| {
            let s = match r {
                ConflictResolution::KeepLocal => "keep_local",
                ConflictResolution::AcceptRemote => "accept_remote",
            };
            (k.clone(), Value::String(s.to_string()))
        })
        .collect();
    let policy_str = match input.policy {
        SyncConflictPolicy::LatestWins => "latest_wins",
        SyncConflictPolicy::Manual => "manual",
    };

    let val = invoke_sync_action(
        s,
        &b.plugin_id,
        json!({
            "action": "sync-plan-merge",
            "base_hashes": input.base_hashes,
            "local_hashes": local_hashes,
            "remote_hashes": remote_hashes,
            "local_updated_at": local_ts,
            "remote_updated_at": remote_ts,
            "remote_default_updated_at": input.remote_manifest.map(|m| m.updated_at).unwrap_or(0),
            "policy": policy_str,
            "resolutions": res_json,
        }),
        CACHE_BUDGET,
    )
    .await
    .map_err(map_plugin_err)?;

    let mut plan = ThreeWayPlan::default();
    if let Some(map) = val.get("statuses").and_then(Value::as_object) {
        for (k, v) in map {
            let st = match v.as_str() {
                Some("clean") => FileStatus::Clean,
                Some("remote_ahead") => FileStatus::RemoteAhead,
                Some("local_ahead") => FileStatus::LocalAhead,
                Some("converged") => FileStatus::Converged,
                Some("conflict") => FileStatus::Conflict,
                _ => continue,
            };
            plan.statuses.insert(k.clone(), st);
        }
    }
    let read_list = |key: &str| -> Vec<String> {
        val.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    plan.remote_ahead = read_list("remote_ahead");
    plan.local_ahead = read_list("local_ahead");
    plan.converged = read_list("converged");

    if let Some(arr) = val.get("conflicts").and_then(Value::as_array) {
        for item in arr {
            let Some(path) = item.get("path").and_then(Value::as_str) else {
                continue;
            };
            plan.conflicts.push(ConflictEntry {
                path: path.to_string(),
                base_hash: item
                    .get("base_hash")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                local_hash: item
                    .get("local_hash")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                remote_hash: item
                    .get("remote_hash")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                local_preview: preview_bytes_redacted(path, input.local_files.get(path)),
                remote_preview: preview_bytes_redacted(path, input.remote_files.get(path)),
            });
        }
    }

    let mut auto = BTreeMap::new();
    if let Some(obj) = val.get("auto_resolutions").and_then(Value::as_object) {
        for (k, v) in obj {
            match v.as_str() {
                Some("keep_local") => {
                    auto.insert(k.clone(), ConflictResolution::KeepLocal);
                }
                Some("accept_remote") => {
                    auto.insert(k.clone(), ConflictResolution::AcceptRemote);
                }
                _ => {}
            }
        }
    }

    Ok((plan, auto))
}
