//! 远程同步插件传输桥接（动态发现声明 `remote-sync` 能力的活跃 `Slot::Tools` 插件）。
//!
//! - 不硬编码任何具体插件 ID（严守 Core/Plugin 边界红线）；
//! - 通过 `ui-decl#invoke-action` 与活跃同步插件交换纯 JSON / Base64 快照；
//! - 零系统 `git` CLI、零 Windows MSYS2 / DLL 依赖，自动复用宿主 `http-send` 与全局代理。

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use zenpie_api::SyncTestResult;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::unwrap_result;
use zenpie_x::sync::{SyncConfig, SyncError, is_hard_excluded, parse_github_owner_repo};

use crate::gateway::Shared;
use crate::gateway::tools_reflect::active_tools_plugins;

const PROBE_BUDGET: Duration = Duration::from_secs(5);
const NETWORK_BUDGET: Duration = Duration::from_secs(60);
const CACHE_BUDGET: Duration = Duration::from_secs(10);

/// 当前活跃的远程同步插件描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SyncBackendPlugin {
    /// 活跃插件 ID。
    pub(super) plugin_id: String,
    /// 面向用户的后端名称（来自插件声明或清单名）。
    pub(super) label: String,
}

async fn invoke_sync_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let plugin = s
        .loader
        .plugin(plugin_id)
        .await
        .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
    let payload = json!({
        "module": "default",
        "call": call,
    });
    let out = plugin
        .call(
            &CallContext::host().with_budget(budget),
            "ui-decl",
            "invoke-action",
            serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await
        .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
    unwrap_result(out.value.unwrap_or(Value::Null))
}

fn map_plugin_err(err: PluginError) -> SyncError {
    match err.code {
        ErrorCode::InvalidInput => SyncError::Invalid(err.message),
        ErrorCode::CapabilityDenied => SyncError::ExcludedPath(err.message),
        _ => SyncError::RemoteTransport(err.message),
    }
}

/// 动态扫描当前所有活跃 `Slot::Tools` 插件，找到声明 `capability == "remote-sync"` 的后端。
pub(super) async fn discover_sync_backend(s: &Shared) -> Option<SyncBackendPlugin> {
    let candidates = active_tools_plugins(s);
    let infos = s.plugin_infos();
    for plugin_id in candidates {
        let Ok(val) = invoke_sync_action(
            s,
            &plugin_id,
            json!({"action": "sync-backend-info"}),
            PROBE_BUDGET,
        )
        .await
        else {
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
        return Some(SyncBackendPlugin { plugin_id, label });
    }
    None
}

/// 要求必须存在活跃的远程同步插件，否则返回 `SyncError::PluginNotInstalled`。
pub(super) async fn require_sync_backend(s: &Shared) -> Result<SyncBackendPlugin, SyncError> {
    discover_sync_backend(s)
        .await
        .ok_or(SyncError::PluginNotInstalled)
}

fn target_fields(remote_url: &str, branch: &str) -> (String, String, String, String) {
    let trimmed = remote_url.trim();
    let (owner, repo) = parse_github_owner_repo(trimmed).unwrap_or_default();
    let eff_branch = if branch.trim().is_empty() {
        "main".to_string()
    } else {
        branch.trim().to_string()
    };
    (owner, repo, trimmed.to_string(), eff_branch)
}

/// 测试目标私有仓库与上传 Token 连通性。
pub(super) async fn test_connection(
    s: &Shared,
    backend: &SyncBackendPlugin,
    owner: &str,
    repo: &str,
    remote_url: &str,
    branch: &str,
    token: Option<&str>,
) -> Result<SyncTestResult, SyncError> {
    let (parsed_owner, parsed_repo, url, eff_branch) = target_fields(remote_url, branch);
    let eff_owner = if owner.trim().is_empty() {
        parsed_owner
    } else {
        owner.trim().to_string()
    };
    let eff_repo = if repo.trim().is_empty() {
        parsed_repo
    } else {
        repo.trim().to_string()
    };
    let mut call = json!({
        "action": "sync-remote-check",
        "owner": eff_owner,
        "repo": eff_repo,
        "remote_url": url,
        "branch": eff_branch,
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
            .unwrap_or_default()
            .to_string(),
        branch: val
            .get("branch")
            .and_then(Value::as_str)
            .unwrap_or(&eff_branch)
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

/// 获取远端分支最新 commit SHA（空仓或分支未建立返回 `Ok(None)`）。
pub(super) async fn fetch_head(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
) -> Result<Option<String>, SyncError> {
    let (owner, repo, url, branch) = target_fields(&cfg.remote_url, &cfg.branch);
    let mut call = json!({
        "action": "sync-remote-fetch",
        "owner": owner,
        "repo": repo,
        "remote_url": url,
        "branch": branch,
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

/// 读取远端某个 commit 的全部受管文件（`cache_only = true` 仅读插件本地缓存，零网络请求）。
pub(super) async fn read_tree(
    s: &Shared,
    backend: &SyncBackendPlugin,
    cfg: &SyncConfig,
    token: Option<&str>,
    commit_hash: &str,
    cache_only: bool,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let (owner, repo, url, branch) = target_fields(&cfg.remote_url, &cfg.branch);
    let mut call = json!({
        "action": "sync-remote-read-tree",
        "owner": owner,
        "repo": repo,
        "remote_url": url,
        "branch": branch,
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

/// 通过同步插件原子提交并快进推送文件快照；并发碰撞时返回 [`SyncError::NonFastForward`]。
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
    let (owner, repo, url, branch) = target_fields(&cfg.remote_url, &cfg.branch);
    let mut call = json!({
        "action": "sync-remote-commit-push",
        "owner": owner,
        "repo": repo,
        "remote_url": url,
        "branch": branch,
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
