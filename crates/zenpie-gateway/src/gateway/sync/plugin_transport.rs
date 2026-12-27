use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use zenpie_api::{SyncBackendUiHints, SyncTestResult};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_x::json::{Map, Value, json};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NormalizedSyncTarget {
    pub(super) owner: String,
    pub(super) repo: String,
    pub(super) slug: String,
    pub(super) remote_url: String,
    pub(super) branch: String,
}

fn opt_trimmed(val: &Value, key: &str) -> Option<String> {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn str_or(val: &Value, key: &str, fallback: &str) -> String {
    val.get(key)
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_string()
}

fn str_list(val: &Value, key: &str) -> Vec<String> {
    val.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn default_branch_or(branch: &str) -> String {
    let t = branch.trim();
    if t.is_empty() { "main" } else { t }.to_string()
}

fn map_plugin_err(err: PluginError) -> SyncError {
    match err.code {
        ErrorCode::InvalidInput => SyncError::Invalid(err.message),
        ErrorCode::CapabilityDenied => SyncError::ExcludedPath(err.message),
        _ => SyncError::RemoteTransport(err.message),
    }
}

async fn invoke_sync_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, SyncError> {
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
    .map_err(map_plugin_err)
}

async fn call_remote(
    s: &Shared,
    backend: &SyncBackendPlugin,
    action: &str,
    repo: (&str, &str),
    token: Option<&str>,
    extra: &[(&str, Value)],
    budget: Duration,
) -> Result<Value, SyncError> {
    let (target, branch) = repo;
    let mut call = json!({
        "action": action,
        "target": target.trim(),
        "branch": default_branch_or(branch),
    });
    for (k, v) in extra {
        call[*k] = v.clone();
    }
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        call["token"] = json!(tok);
    }
    invoke_sync_action(s, &backend.plugin_id, call, budget).await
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

pub(super) async fn discover_sync_backend(s: &Shared) -> Option<SyncBackendPlugin> {
    let infos = s.plugin_infos();
    for plugin_id in active_tools_plugins(s) {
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
        let h = SyncBackendUiHints {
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
        let has_hint = [
            &h.dialog_title,
            &h.dialog_description,
            &h.owner_label,
            &h.repo_label,
            &h.target_label,
            &h.token_label,
        ]
        .iter()
        .any(|f| f.is_some());
        return Some(SyncBackendPlugin {
            plugin_id,
            label: opt_trimmed(&val, "label").unwrap_or(manifest_name),
            normalize_target: val
                .get("normalize_target")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            plan_merge: val
                .get("plan_merge")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            ui_hints: has_hint.then_some(h),
        });
    }
    None
}

pub(super) async fn require_sync_backend(s: &Shared) -> Result<SyncBackendPlugin, SyncError> {
    discover_sync_backend(s)
        .await
        .ok_or(SyncError::PluginNotInstalled)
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
        json!({"action": "sync-normalize-target", "target": eff_target, "branch": eff_branch}),
        PROBE_BUDGET,
    )
    .await?;
    Ok(NormalizedSyncTarget {
        owner: str_or(&val, "owner", ""),
        repo: str_or(&val, "repo", ""),
        slug: str_or(&val, "slug", eff_target),
        remote_url: str_or(&val, "remote_url", eff_target),
        branch: str_or(&val, "branch", &eff_branch),
    })
}

pub(super) async fn test_connection(
    s: &Shared,
    backend: &SyncBackendPlugin,
    target: &str,
    branch: &str,
    token: Option<&str>,
) -> Result<SyncTestResult, SyncError> {
    let t = normalize_target(s, backend, target, branch).await?;
    let val = call_remote(
        s,
        backend,
        "sync-remote-check",
        (&t.remote_url, &t.branch),
        token,
        &[],
        NETWORK_BUDGET,
    )
    .await?;
    Ok(SyncTestResult {
        ok: val.get("ok").and_then(Value::as_bool).unwrap_or(true),
        plugin_id: backend.plugin_id.clone(),
        slug: str_or(&val, "slug", &t.slug),
        branch: str_or(&val, "branch", &t.branch),
        private: val.get("private").and_then(Value::as_bool).unwrap_or(true),
        head_commit: val
            .get("head_commit")
            .and_then(Value::as_str)
            .map(str::to_string),
        message: str_or(&val, "message", "连接成功"),
    })
}

pub(super) async fn fetch_head(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
) -> Result<Option<String>, SyncError> {
    let val = call_remote(
        s,
        backend,
        "sync-remote-fetch",
        (&cfg.remote_url, &cfg.branch),
        token,
        &[],
        NETWORK_BUDGET,
    )
    .await?;
    Ok(opt_trimmed(&val, "commit"))
}

pub(super) async fn read_tree(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
    commit_hash: &str,
    cache_only: bool,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let val = call_remote(
        s,
        backend,
        "sync-remote-read-tree",
        (&cfg.remote_url, &cfg.branch),
        (!cache_only).then_some(token).flatten(),
        &[
            ("commit", json!(commit_hash)),
            ("cache_only", json!(cache_only)),
        ],
        if cache_only {
            CACHE_BUDGET
        } else {
            NETWORK_BUDGET
        },
    )
    .await?;
    let mut out = BTreeMap::new();
    for (rel, b64_val) in val
        .get("files")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if rel == ".gitignore" || is_hard_excluded(rel) {
            continue;
        }
        let Some(b64_str) = b64_val.as_str() else {
            continue;
        };
        let bytes = zenpie_x::base64::decode_standard(b64_str.trim())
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
    let mut encoded = Map::with_capacity(files.len());
    for (rel, bytes) in files {
        if rel != ".gitignore" && is_hard_excluded(rel) {
            return Err(SyncError::ExcludedPath(rel.clone()));
        }
        encoded.insert(
            rel.clone(),
            Value::String(zenpie_x::base64::encode_standard(bytes)),
        );
    }
    let val = call_remote(
        s,
        backend,
        "sync-remote-commit-push",
        (&cfg.remote_url, &cfg.branch),
        token,
        &[
            ("base_commit", json!(base_commit)),
            ("files", Value::Object(encoded)),
            ("message", json!(commit_message)),
        ],
        NETWORK_BUDGET,
    )
    .await?;
    if val
        .get("non_fast_forward")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(SyncError::NonFastForward);
    }
    opt_trimmed(&val, "commit")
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
        return text.into_owned();
    }
    let mut end = 512;
    while !text.is_char_boundary(end) && end > 0 {
        end -= 1;
    }
    format!("{}…（共 {} 字节）", &text[..end], b.len())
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

fn parse_resolution(s: Option<&str>) -> Option<ConflictResolution> {
    match s {
        Some("keep_local") => Some(ConflictResolution::KeepLocal),
        Some("accept_remote") => Some(ConflictResolution::AcceptRemote),
        _ => None,
    }
}

fn hash_map(files: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(k, v)| (k.clone(), sha256_hex(v)))
        .collect()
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
    let b = backend
        .filter(|b| b.plan_merge)
        .ok_or(SyncError::PluginNotInstalled)?;
    let all_keys: BTreeSet<&str> = input
        .base_hashes
        .keys()
        .chain(input.local_files.keys())
        .chain(input.remote_files.keys())
        .map(String::as_str)
        .collect();
    let remote_default_ts = input.remote_manifest.map_or(0, |m| m.updated_at);
    let (mut local_ts, mut remote_ts) = (Map::new(), Map::new());
    for k in all_keys {
        let mut l = input.local_updated_at.get(k).copied().unwrap_or(0);
        let remote_entry = input
            .remote_manifest
            .and_then(|m| m.file_updated_at.get(k).copied());
        let mut r = remote_entry.unwrap_or(remote_default_ts);
        if input.policy == SyncConflictPolicy::LatestWins {
            let lv = input
                .local_files
                .get(k)
                .and_then(|b| json_schema_version(b));
            let rv = input
                .remote_files
                .get(k)
                .and_then(|b| json_schema_version(b));
            match (lv, rv) {
                (Some(a), Some(c)) if a > c => l = l.max(r).saturating_add(1),
                (Some(a), Some(c)) if c > a => r = r.max(l).saturating_add(1),
                _ if l == r && (l > 0 || input.local_files.contains_key(k)) => {
                    l = l.saturating_add(1);
                }
                _ => {}
            }
        }
        if l > 0 || input.local_updated_at.contains_key(k) {
            local_ts.insert(k.to_string(), json!(l));
        }
        if r > 0 || remote_entry.is_some() {
            remote_ts.insert(k.to_string(), json!(r));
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
            "local_hashes": hash_map(input.local_files),
            "remote_hashes": hash_map(input.remote_files),
            "local_updated_at": local_ts,
            "remote_updated_at": remote_ts,
            "remote_default_updated_at": remote_default_ts,
            "policy": policy_str,
            "resolutions": res_json,
        }),
        CACHE_BUDGET,
    )
    .await?;

    let mut plan = ThreeWayPlan {
        remote_ahead: str_list(&val, "remote_ahead"),
        local_ahead: str_list(&val, "local_ahead"),
        converged: str_list(&val, "converged"),
        ..ThreeWayPlan::default()
    };
    for (k, v) in val
        .get("statuses")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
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
    for item in val
        .get("conflicts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(path) = item.get("path").and_then(Value::as_str) else {
            continue;
        };
        let opt_s = |k: &str| item.get(k).and_then(Value::as_str).map(str::to_string);
        plan.conflicts.push(ConflictEntry {
            path: path.to_string(),
            base_hash: opt_s("base_hash"),
            local_hash: opt_s("local_hash"),
            remote_hash: opt_s("remote_hash"),
            local_preview: preview_bytes_redacted(path, input.local_files.get(path)),
            remote_preview: preview_bytes_redacted(path, input.remote_files.get(path)),
        });
    }
    let auto = val
        .get("auto_resolutions")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| parse_resolution(v.as_str()).map(|r| (k.clone(), r)))
        .collect();
    Ok((plan, auto))
}
