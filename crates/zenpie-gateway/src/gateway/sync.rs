//! 跨设备配置与四维 Profile 私有 Git 同步协调器及管理 API（13-cross-device-sync.md、ADR-0007）。
//!
//! - 严格遵守单写者边界（11 规范 §2.2）：通过 `export_gateway_snapshot` / `import_gateway_snapshot`
//!   与 `Shared`（唯一 `gateway.json` 写者）交换规范 JSON；
//! - 严禁同步 `instance_id`、`trust-ledger.toml`、`master.key`、`admin_keys`、插件二进制或窗口像素坐标；
//! - 冲突时严格暂停，绝不静默覆写；遇到远端修改不同文件导致 non-fast-forward 时自动无冲突合并；
//! - 远端无头模式下自动原样保留仓库中已有的 `local/` 子树。

mod local;
mod snapshot;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use zenpie_api::{
    SyncConfigDto, SyncConfigUpdateResponse, SyncConflictItem,
    SyncConflictPolicy as ApiSyncConflictPolicy, SyncGatewaySnapshot, SyncImportResult,
    SyncPullRequest, SyncPullResult, SyncPushRequest, SyncPushResult, SyncResolutionChoice,
    SyncResolveRequest, SyncStatus, paths,
};
use zenpie_x::now_unix_secs;
use zenpie_x::sync::{
    ConflictEntry, ConflictResolution, GitRunner, PathContext, SecretsEnvelope, SyncConfig,
    SyncConflictPolicy as CoreSyncConflictPolicy, SyncError, SyncKey, SyncLock, SyncManifest,
    SyncState, canonical_json_bytes, compute_three_way, is_hard_excluded, normalize_lf, sha256_hex,
};

use self::local::{
    effective_base_hashes, export_local_files, extract_pending_agent_active,
    filter_remote_for_scope, has_local_domain_data, import_local_files, parse_remote_manifest,
    refresh_local_timestamps, remote_has_enabled_local_domain, resolve_latest_wins,
};
pub(crate) use self::snapshot::{
    export_gateway_snapshot, export_gateway_snapshot_with_pending, import_gateway_snapshot,
};
use super::Shared;
use super::admin::AdminError;

/// 管理面 `/api/v1/sync/*` 路由表（挂在 `require_admin` 鉴权层下）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::SYNC_STATUS, get(api_status))
        .route(paths::SYNC_CONFIG, put(api_put_config))
        .route(paths::SYNC_EXPORT, get(api_export))
        .route(paths::SYNC_IMPORT, post(api_import))
        .route(paths::SYNC_FETCH, post(api_fetch))
        .route(paths::SYNC_PULL, post(api_pull))
        .route(paths::SYNC_PUSH, post(api_push))
        .route(paths::SYNC_RESOLVE, post(api_resolve))
}

fn sync_err_to_admin(err: SyncError) -> AdminError {
    match err {
        SyncError::GitNotFound => AdminError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "git_not_found",
            err.to_string(),
        ),
        SyncError::Busy => AdminError::new(StatusCode::CONFLICT, "sync_busy", err.to_string()),
        SyncError::NotConfigured => AdminError::new(
            StatusCode::BAD_REQUEST,
            "sync_not_configured",
            err.to_string(),
        ),
        SyncError::HasConflicts(_) => {
            AdminError::new(StatusCode::CONFLICT, "sync_conflicts", err.to_string())
        }
        SyncError::DecryptFailed(_) => AdminError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sync_decrypt_failed",
            err.to_string(),
        ),
        SyncError::UnmappedAbsolutePath(_) => AdminError::new(
            StatusCode::BAD_REQUEST,
            "unmapped_absolute_path",
            err.to_string(),
        ),
        SyncError::ExcludedPath(_) | SyncError::Invalid(_) => {
            AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", err.to_string())
        }
        SyncError::NonFastForward => {
            AdminError::new(StatusCode::CONFLICT, "non_fast_forward", err.to_string())
        }
        SyncError::GitCommand { .. } | SyncError::Io(_) => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_failed",
            err.to_string(),
        ),
        _ => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_failed",
            err.to_string(),
        ),
    }
}

fn api_conflict_policy(p: CoreSyncConflictPolicy) -> ApiSyncConflictPolicy {
    match p {
        CoreSyncConflictPolicy::LatestWins => ApiSyncConflictPolicy::LatestWins,
        CoreSyncConflictPolicy::Manual => ApiSyncConflictPolicy::Manual,
    }
}

fn core_conflict_policy(p: ApiSyncConflictPolicy) -> CoreSyncConflictPolicy {
    match p {
        ApiSyncConflictPolicy::Manual => CoreSyncConflictPolicy::Manual,
        ApiSyncConflictPolicy::LatestWins | _ => CoreSyncConflictPolicy::LatestWins,
    }
}

fn config_to_dto(cfg: &SyncConfig, key: Option<&SyncKey>) -> SyncConfigDto {
    SyncConfigDto {
        enabled: cfg.enabled,
        remote_url: cfg.remote_url.clone(),
        branch: cfg.branch.clone(),
        device_name: cfg.device_name.clone(),
        sync_secrets: cfg.sync_secrets,
        sync_peers_template: cfg.sync_peers_template,
        sync_desktop_prefs: cfg.sync_desktop_prefs,
        sync_agents_md: cfg.sync_agents_md,
        auto_fetch_interval_mins: cfg.auto_fetch_interval_mins,
        auto_sync: cfg.auto_sync,
        conflict_policy: api_conflict_policy(cfg.conflict_policy),
        proxy: cfg.proxy.clone(),
        sync_key_phrase: None,
        generate_sync_key: false,
        has_sync_key: key.is_some(),
        sync_key_fingerprint: key.map(SyncKey::fingerprint),
    }
}

fn conflict_to_api(c: &ConflictEntry) -> SyncConflictItem {
    SyncConflictItem {
        path: c.path.clone(),
        base_hash: c.base_hash.clone(),
        local_hash: c.local_hash.clone(),
        remote_hash: c.remote_hash.clone(),
        local_preview: c.local_preview.clone(),
        remote_preview: c.remote_preview.clone(),
    }
}

fn load_sync_key(s: &Shared) -> Result<Option<SyncKey>, SyncError> {
    SyncKey::load_from_env_or_file(&s.dirs.sync_key_path()).map_err(SyncError::from)
}

fn load_git_token(s: &Shared) -> Option<String> {
    if let Ok(env_tok) = std::env::var("ZENPIE_SYNC_GIT_TOKEN")
        && !env_tok.trim().is_empty()
    {
        return Some(env_tok.trim().to_string());
    }
    std::fs::read_to_string(s.dirs.sync_git_token_path())
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn build_git_runner(s: &Shared, cfg: &SyncConfig) -> Result<GitRunner, SyncError> {
    let token = load_git_token(s);
    let net_cfg = zenpie_x::proxy::load_network_config(&s.dirs).unwrap_or_default();
    Ok(
        GitRunner::new(s.dirs.sync_empty_hooks_dir(), cfg.proxy.clone())?
            .with_network_config(net_cfg)
            .with_askpass_token(token),
    )
}

// ------------------------------------------------------------------ 完整同步协调流程（Status / Fetch / Pull / Push / Resolve）

/// 组装本机全部受管文件（`gateway/*` + 可选 `local/*` + 可选 E2EE `secrets/secrets.enc.json`）。
fn build_local_tree(
    s: &Shared,
    sync_cfg: &SyncConfig,
    sync_key: Option<&SyncKey>,
    existing_remote_secrets: Option<&SecretsEnvelope>,
    include_local_domain: bool,
    pending_agent_active: &[String],
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let path_ctx = PathContext::current(&s.dirs, None);
    let gw = export_gateway_snapshot_with_pending(
        s,
        sync_cfg,
        sync_cfg.sync_secrets,
        pending_agent_active,
    )?;
    let mut tree: BTreeMap<String, Vec<u8>> = gw
        .files
        .into_iter()
        .map(|(k, v)| (k, normalize_lf(&v)))
        .collect();

    if include_local_domain {
        let local = export_local_files(s, sync_cfg, &path_ctx)?;
        tree.extend(local);
    }

    if sync_cfg.sync_secrets {
        let key = sync_key.ok_or_else(|| {
            SyncError::DecryptFailed(
                "已开启凭据同步（sync_secrets = true），但本机未配置 SyncKey".into(),
            )
        })?;
        let envelope = SecretsEnvelope::seal_map(key, &gw.secrets, existing_remote_secrets)?;
        let val = serde_json::to_value(&envelope).map_err(|e| SyncError::Invalid(e.to_string()))?;
        tree.insert(
            "secrets/secrets.enc.json".into(),
            canonical_json_bytes(&val),
        );
    }

    Ok(tree)
}

fn parse_remote_secrets(
    remote: &BTreeMap<String, Vec<u8>>,
) -> Result<Option<SecretsEnvelope>, SyncError> {
    let Some(raw) = remote.get("secrets/secrets.enc.json") else {
        return Ok(None);
    };
    let env: SecretsEnvelope = serde_json::from_slice(raw)
        .map_err(|e| SyncError::DecryptFailed(format!("secrets/secrets.enc.json 格式损坏：{e}")))?;
    Ok(Some(env))
}

fn verify_and_open_remote_secrets(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
    sync_key: Option<&SyncKey>,
) -> Result<BTreeMap<String, String>, SyncError> {
    let Some(env) = parse_remote_secrets(remote)? else {
        return Ok(BTreeMap::new());
    };
    if !sync_cfg.sync_secrets {
        return Ok(BTreeMap::new());
    }
    let key = sync_key.ok_or_else(|| {
        SyncError::DecryptFailed("远端包含加密凭据且本机已开启 sync_secrets，但缺少 SyncKey".into())
    })?;
    if let Some(raw_manifest) = remote.get("manifest.json")
        && let Ok(manifest) = serde_json::from_slice::<SyncManifest>(raw_manifest)
        && let Some(expected_fp) = manifest.sync_key_fingerprint.as_deref()
    {
        key.verify_fingerprint(expected_fp)?;
    }
    env.open_map(key).map_err(SyncError::from)
}

/// 读取当前同步状态（不发起网络请求，首帧零阻塞）。
pub(crate) fn sync_status(s: &Shared) -> Result<SyncStatus, SyncError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let state = SyncState::load(&s.dirs.sync_state_path());
    let key = load_sync_key(s).ok().flatten();
    let runner = build_git_runner(s, &cfg)?;
    let (git_available, git_version) = match runner.check_available() {
        Ok(v) => (true, Some(v)),
        Err(_) => (false, None),
    };

    let (local_ahead, remote_ahead, converged, conflicts) = if cfg.enabled {
        let remote_full = state
            .last_remote_commit
            .as_deref()
            .and_then(|c| runner.read_tree(&s.dirs.sync_repo_dir(), c).ok())
            .unwrap_or_default();
        let include_local =
            has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
        let existing_secrets = parse_remote_secrets(&remote_full).ok().flatten();
        let local_files = build_local_tree(
            s,
            &cfg,
            key.as_ref(),
            existing_secrets.as_ref(),
            include_local,
            &state.pending_agent_active,
        )
        .unwrap_or_default();
        let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);
        let eff_base = effective_base_hashes(&state, &local_files);
        let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
        let conflicts = plan.conflicts.iter().map(conflict_to_api).collect();
        (
            plan.local_ahead,
            plan.remote_ahead,
            plan.converged,
            conflicts,
        )
    } else {
        (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            state
                .pending_conflicts
                .iter()
                .map(conflict_to_api)
                .collect(),
        )
    };

    Ok(SyncStatus {
        enabled: cfg.enabled,
        git_available,
        git_version,
        config: config_to_dto(&cfg, key.as_ref()),
        last_synced_commit: state.last_synced_commit,
        last_synced_at: state.last_synced_at,
        last_remote_commit: state.last_remote_commit,
        local_ahead,
        remote_ahead,
        converged,
        conflicts,
        pending_install_plugins: state.pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
    })
}

/// 更新 `config/sync.toml` 与可选 `SyncKey`。
pub(crate) fn update_sync_config(
    s: &Shared,
    req: SyncConfigDto,
) -> Result<SyncConfigUpdateResponse, SyncError> {
    let mut cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let prev_remote = cfg.remote_url.clone();
    let prev_branch = cfg.branch.clone();
    cfg.enabled = req.enabled;
    cfg.remote_url = req.remote_url.trim().to_string();
    if !req.branch.trim().is_empty() {
        cfg.branch = req.branch.trim().to_string();
    }
    if !req.device_name.trim().is_empty() {
        cfg.device_name = req.device_name.trim().to_string();
    }
    cfg.sync_secrets = req.sync_secrets;
    cfg.sync_peers_template = req.sync_peers_template;
    cfg.sync_desktop_prefs = req.sync_desktop_prefs;
    cfg.sync_agents_md = req.sync_agents_md;
    cfg.auto_fetch_interval_mins = req.auto_fetch_interval_mins;
    cfg.auto_sync = req.auto_sync;
    cfg.conflict_policy = core_conflict_policy(req.conflict_policy);
    let proxy = req.proxy.trim();
    cfg.proxy = if proxy.is_empty() {
        "inherit".into()
    } else {
        proxy.to_string()
    };
    cfg.validate()?;

    let mut generated_sync_key = None;
    let mut active_key = load_sync_key(s)?;
    if let Some(phrase) = req
        .sync_key_phrase
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    {
        let parsed = SyncKey::from_recovery_phrase(phrase)?;
        parsed.save_to_file(&s.dirs.sync_key_path())?;
        active_key = Some(parsed);
    } else if req.generate_sync_key {
        let fresh = SyncKey::generate()?;
        fresh.save_to_file(&s.dirs.sync_key_path())?;
        generated_sync_key = Some(fresh.to_recovery_phrase());
        active_key = Some(fresh);
    }

    cfg.save(&s.dirs.sync_config_path())?;
    // 切换仓库地址、分支或解绑清空仓库时，清理旧仓的基线哈希与残留冲突，避免跨仓误报三方冲突
    if prev_remote != cfg.remote_url || prev_branch != cfg.branch {
        let mut state = SyncState::load(&s.dirs.sync_state_path());
        state.last_synced_commit = None;
        state.last_synced_at = None;
        state.last_remote_commit = None;
        state.base_hashes.clear();
        state.local_file_hashes.clear();
        state.local_file_updated_at.clear();
        state.pending_conflicts.clear();
        state.resolutions.clear();
        state.pending_agent_active.clear();
        let _ = state.save(&s.dirs.sync_state_path());
    }
    s.emit("sync.status_changed", json!({"what": "config.updated"}));
    Ok(SyncConfigUpdateResponse {
        config: config_to_dto(&cfg, active_key.as_ref()),
        generated_sync_key,
    })
}

/// 只读 `git fetch` 并刷新三方哈希差异，绝不改写任何本地配置文件。
pub(crate) fn sync_fetch(s: &Shared) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, &cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;
    let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;

    let mut state = SyncState::load(&s.dirs.sync_state_path());
    state.last_remote_commit = remote_commit.clone();

    let key = load_sync_key(s)?;
    let remote_full = match &remote_commit {
        Some(c) => runner.read_tree(&repo_dir, c)?,
        None => BTreeMap::new(),
    };
    let include_local =
        has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
    let existing_secrets = parse_remote_secrets(&remote_full).ok().flatten();
    let local_files = build_local_tree(
        s,
        &cfg,
        key.as_ref(),
        existing_secrets.as_ref(),
        include_local,
        &state.pending_agent_active,
    )?;
    let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);
    refresh_local_timestamps(&mut state, &local_files, now_unix_secs());
    let eff_base = effective_base_hashes(&state, &local_files);
    let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
    state.pending_conflicts = plan.conflicts;
    state.save(&s.dirs.sync_state_path())?;

    s.emit("sync.status_changed", json!({"what": "fetched"}));
    sync_status(s)
}

/// 预览或应用无冲突的远端变更（`apply = false` 仅预览，`apply = true` 导入并更新基线）。
pub(crate) async fn sync_pull(s: &Arc<Shared>, apply: bool) -> Result<SyncPullResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, &cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;
    let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;
    let remote_full = match &remote_commit {
        Some(c) => runner.read_tree(&repo_dir, c)?,
        None => BTreeMap::new(),
    };

    let mut state = SyncState::load(&s.dirs.sync_state_path());
    state.last_remote_commit = remote_commit.clone();

    let key = load_sync_key(s)?;
    let include_local =
        has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
    let existing_secrets = parse_remote_secrets(&remote_full)?;
    let local_files = build_local_tree(
        s,
        &cfg,
        key.as_ref(),
        existing_secrets.as_ref(),
        include_local,
        &state.pending_agent_active,
    )?;
    let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);

    let now = now_unix_secs();
    let remote_manifest = parse_remote_manifest(&remote_full);
    refresh_local_timestamps(&mut state, &local_files, now);

    // 在应用任何变更前优先校验 SyncKey 指纹与密文完整性（严格 fail-closed，13 规范 §4.2）
    let decrypted_secrets = if apply {
        verify_and_open_remote_secrets(&remote_full, &cfg, key.as_ref())?
    } else {
        BTreeMap::new()
    };

    let eff_base = effective_base_hashes(&state, &local_files);
    let mut plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
    if cfg.conflict_policy == CoreSyncConflictPolicy::LatestWins {
        resolve_latest_wins(&mut plan, &mut state, remote_manifest.as_ref(), apply);
    }
    if !plan.conflicts.is_empty() {
        state.pending_conflicts = plan.conflicts.clone();
        state.save(&s.dirs.sync_state_path())?;
        return Ok(SyncPullResult {
            applied: false,
            commit: remote_commit,
            applied_files: Vec::new(),
            remote_ahead: plan.remote_ahead,
            conflicts: plan.conflicts.iter().map(conflict_to_api).collect(),
            pending_install_plugins: state.pending_install_plugins,
            pending_sync_agents: state.pending_sync_agents,
        });
    }

    if !apply {
        state.pending_conflicts.clear();
        state.save(&s.dirs.sync_state_path())?;
        return Ok(SyncPullResult {
            applied: false,
            commit: remote_commit,
            applied_files: Vec::new(),
            remote_ahead: plan.remote_ahead,
            conflicts: Vec::new(),
            pending_install_plugins: state.pending_install_plugins,
            pending_sync_agents: state.pending_sync_agents,
        });
    }

    let mut gw_files = BTreeMap::new();
    let mut local_updates = BTreeMap::new();
    for path in &plan.remote_ahead {
        if let Some(bytes) = remote_scoped.get(path) {
            if path.starts_with("gateway/") {
                gw_files.insert(path.clone(), String::from_utf8_lossy(bytes).into_owned());
            } else if path.starts_with("local/") {
                local_updates.insert(path.clone(), bytes.clone());
            }
        }
    }

    let mut applied_files = Vec::new();
    let path_ctx = PathContext::current(&s.dirs, None);
    let (local_applied, pending_sync_agents) = import_local_files(s, &local_updates, &path_ctx)?;
    applied_files.extend(local_applied);

    let mut pending_install_plugins = Vec::new();
    let mut next_pending_agent_active = state.pending_agent_active.clone();
    if !gw_files.is_empty() || !decrypted_secrets.is_empty() {
        let had_desired = gw_files.contains_key("gateway/plugins-desired.json");
        let imp = import_gateway_snapshot(
            s,
            &SyncGatewaySnapshot {
                files: gw_files.clone(),
                secrets: decrypted_secrets,
            },
        )
        .await?;
        applied_files.extend(imp.applied_files);
        pending_install_plugins = imp.pending_install_plugins;
        if had_desired {
            next_pending_agent_active =
                extract_pending_agent_active(&gw_files, &pending_install_plugins);
        }
    }
    if remote_scoped.contains_key("secrets/secrets.enc.json")
        && plan
            .remote_ahead
            .iter()
            .any(|p| p == "secrets/secrets.enc.json")
    {
        applied_files.push("secrets/secrets.enc.json".into());
    }

    // 更新基线哈希与文件时间戳：被采纳的 remote_ahead 与已收敛的 converged 推进到远端
    for path in plan.remote_ahead.iter().chain(plan.converged.iter()) {
        if let Some(bytes) = remote_scoped.get(path) {
            let h = sha256_hex(bytes);
            state.base_hashes.insert(path.clone(), h.clone());
            state.local_file_hashes.insert(path.clone(), h);
            let rts = remote_manifest
                .as_ref()
                .and_then(|m| m.file_updated_at.get(path).copied())
                .or_else(|| remote_manifest.as_ref().map(|m| m.updated_at))
                .unwrap_or(now);
            state.local_file_updated_at.insert(path.clone(), rts);
        } else {
            state.base_hashes.remove(path);
            state.local_file_hashes.remove(path);
            state.local_file_updated_at.remove(path);
        }
        state.resolutions.remove(path);
    }
    state.pending_conflicts.clear();
    state.last_synced_commit = remote_commit.clone();
    state.last_synced_at = Some(now);
    state.pending_install_plugins = pending_install_plugins.clone();
    state.pending_agent_active = next_pending_agent_active;
    if !pending_sync_agents.is_empty() {
        let mut merged: BTreeSet<String> = state.pending_sync_agents.into_iter().collect();
        merged.extend(pending_sync_agents.clone());
        state.pending_sync_agents = merged.into_iter().collect();
    }
    state.save(&s.dirs.sync_state_path())?;
    s.emit("sync.status_changed", json!({"what": "pulled"}));

    Ok(SyncPullResult {
        applied: true,
        commit: remote_commit,
        applied_files,
        remote_ahead: plan.remote_ahead,
        conflicts: Vec::new(),
        pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
    })
}

/// 规范导出并推送本地变更至远端仓库；遇非快进并发修改不同文件时自动无冲突合并，同文件冲突依策略裁决或暂停。
pub(crate) async fn sync_push(
    s: &Arc<Shared>,
    message: Option<&str>,
) -> Result<SyncPushResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let key = load_sync_key(s)?;
    sync_push_with_cfg(s, &cfg, key.as_ref(), message, false).await
}

/// 后台周期双向自动同步：未配置/锁定 `SyncKey` 时优雅跳过密文变更，保留远端加密信封并同步其余配置。
pub(crate) async fn sync_auto_cycle(s: &Arc<Shared>) -> Result<SyncPushResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let key = load_sync_key(s).ok().flatten();
    let mut effective_cfg = cfg;
    let mut preserve_remote_fp = false;
    if effective_cfg.sync_secrets && key.is_none() {
        effective_cfg.sync_secrets = false;
        preserve_remote_fp = true;
        tracing::debug!("SyncKey 未解锁，后台自动同步本次跳过凭据变更，仅同步非敏感配置");
    }
    sync_push_with_cfg(s, &effective_cfg, key.as_ref(), None, preserve_remote_fp).await
}

async fn sync_push_with_cfg(
    s: &Arc<Shared>,
    cfg: &SyncConfig,
    key: Option<&SyncKey>,
    message: Option<&str>,
    preserve_remote_fp: bool,
) -> Result<SyncPushResult, SyncError> {
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;

    let mut state = SyncState::load(&s.dirs.sync_state_path());

    for _attempt in 0..3 {
        let now = now_unix_secs();
        let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;
        state.last_remote_commit = remote_commit.clone();
        let remote_full = match &remote_commit {
            Some(c) => runner.read_tree(&repo_dir, c)?,
            None => BTreeMap::new(),
        };
        let remote_manifest = parse_remote_manifest(&remote_full);
        let include_local =
            has_local_domain_data(s, cfg) || remote_has_enabled_local_domain(&remote_full, cfg);
        let existing_secrets = parse_remote_secrets(&remote_full)?;
        let local_files = build_local_tree(
            s,
            cfg,
            key,
            existing_secrets.as_ref(),
            include_local,
            &state.pending_agent_active,
        )?;
        let remote_scoped = filter_remote_for_scope(&remote_full, include_local, cfg);
        refresh_local_timestamps(&mut state, &local_files, now);
        let eff_base = effective_base_hashes(&state, &local_files);
        let mut plan =
            compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
        if cfg.conflict_policy == CoreSyncConflictPolicy::LatestWins {
            resolve_latest_wins(&mut plan, &mut state, remote_manifest.as_ref(), false);
        }

        if !plan.conflicts.is_empty() {
            state.pending_conflicts = plan.conflicts.clone();
            state.save(&s.dirs.sync_state_path())?;
            return Ok(SyncPushResult {
                pushed: false,
                commit: remote_commit,
                pushed_files: Vec::new(),
                auto_merged_remote_files: Vec::new(),
                conflicts: plan.conflicts.iter().map(conflict_to_api).collect(),
            });
        }

        // 若远端在其他互不冲突的文件上领先，先安全合并导入本机，再合并进本次提交（13 规范 §6.2）
        let mut auto_merged = Vec::new();
        if !plan.remote_ahead.is_empty() {
            let decrypted = verify_and_open_remote_secrets(&remote_full, cfg, key)?;
            let mut gw_in = BTreeMap::new();
            let mut local_in = BTreeMap::new();
            for p in &plan.remote_ahead {
                if let Some(b) = remote_scoped.get(p) {
                    if p.starts_with("gateway/") {
                        gw_in.insert(p.clone(), String::from_utf8_lossy(b).into_owned());
                    } else if p.starts_with("local/") {
                        local_in.insert(p.clone(), b.clone());
                    }
                }
            }
            if !local_in.is_empty() {
                let path_ctx = PathContext::current(&s.dirs, None);
                let (_, pending_agents) = import_local_files(s, &local_in, &path_ctx)?;
                if !pending_agents.is_empty() {
                    let mut merged: BTreeSet<String> =
                        state.pending_sync_agents.into_iter().collect();
                    merged.extend(pending_agents);
                    state.pending_sync_agents = merged.into_iter().collect();
                }
            }
            if !gw_in.is_empty() || !decrypted.is_empty() {
                let had_desired = gw_in.contains_key("gateway/plugins-desired.json");
                let imp = import_gateway_snapshot(
                    s,
                    &SyncGatewaySnapshot {
                        files: gw_in.clone(),
                        secrets: decrypted,
                    },
                )
                .await?;
                state.pending_install_plugins = imp.pending_install_plugins;
                if had_desired {
                    state.pending_agent_active =
                        extract_pending_agent_active(&gw_in, &state.pending_install_plugins);
                }
            }
            auto_merged = plan.remote_ahead.clone();
        }

        // 构造待写入仓库的完整合并视图：保留远端非本机管辖子树（例如无头模式保留 local/）
        let mut merged_files = remote_full.clone();
        let mut deleted_paths = Vec::new();
        for path in &plan.local_ahead {
            if let Some(bytes) = local_files.get(path) {
                merged_files.insert(path.clone(), bytes.clone());
            } else {
                merged_files.remove(path);
                deleted_paths.push(path.clone());
            }
        }
        // 若远端为空仓或首次推送，确保所有当前 local_files 都包含在内
        if remote_commit.is_none() {
            for (k, v) in &local_files {
                merged_files.insert(k.clone(), v.clone());
            }
        }

        // 只有在有本机领先文件或首次初始化仓时才写 manifest 并提交推送
        if plan.local_ahead.is_empty() && remote_commit.is_some() {
            for (k, v) in &remote_scoped {
                let h = sha256_hex(v);
                state.base_hashes.insert(k.clone(), h.clone());
                state.local_file_hashes.insert(k.clone(), h);
                let rts = remote_manifest
                    .as_ref()
                    .and_then(|m| m.file_updated_at.get(k).copied())
                    .or_else(|| remote_manifest.as_ref().map(|m| m.updated_at))
                    .unwrap_or(now);
                state.local_file_updated_at.insert(k.clone(), rts);
            }
            for path in &plan.remote_ahead {
                if !remote_scoped.contains_key(path) {
                    state.base_hashes.remove(path);
                    state.local_file_hashes.remove(path);
                    state.local_file_updated_at.remove(path);
                }
            }
            state.pending_conflicts.clear();
            state.resolutions.clear();
            state.last_synced_commit = remote_commit.clone();
            state.last_synced_at = Some(now);
            state.save(&s.dirs.sync_state_path())?;
            if !auto_merged.is_empty() {
                s.emit("sync.status_changed", json!({"what": "pulled"}));
            }
            return Ok(SyncPushResult {
                pushed: false,
                commit: remote_commit,
                pushed_files: Vec::new(),
                auto_merged_remote_files: auto_merged,
                conflicts: Vec::new(),
            });
        }

        let prev_ts_map = remote_manifest.as_ref().map(|m| &m.file_updated_at);
        let prev_updated_at = remote_manifest.as_ref().map_or(0, |m| m.updated_at);
        let local_ahead_set: BTreeSet<&str> = plan.local_ahead.iter().map(String::as_str).collect();
        let mut next_file_updated_at = BTreeMap::new();
        for path in merged_files.keys() {
            if path == "manifest.json" {
                continue;
            }
            let ts = if local_ahead_set.contains(path.as_str()) || remote_commit.is_none() {
                state
                    .local_file_updated_at
                    .get(path)
                    .copied()
                    .filter(|&t| t > 0)
                    .unwrap_or(now)
            } else {
                prev_ts_map
                    .and_then(|m| m.get(path).copied())
                    .unwrap_or(prev_updated_at)
            };
            next_file_updated_at.insert(path.clone(), ts);
        }

        let sync_key_fingerprint = if cfg.sync_secrets {
            key.map(SyncKey::fingerprint)
        } else if preserve_remote_fp {
            remote_manifest
                .as_ref()
                .and_then(|m| m.sync_key_fingerprint.clone())
        } else {
            None
        };

        let manifest = SyncManifest {
            schema_version: 1,
            format: "zenpie-sync".into(),
            sync_key_fingerprint,
            last_device: cfg.device_name.clone(),
            updated_at: now,
            file_updated_at: next_file_updated_at.clone(),
        };
        let manifest_val =
            serde_json::to_value(&manifest).map_err(|e| SyncError::Invalid(e.to_string()))?;
        merged_files.insert("manifest.json".into(), canonical_json_bytes(&manifest_val));

        let commit_msg = message
            .filter(|m| !m.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("sync: update from {}", cfg.device_name));

        match runner.commit_and_push(
            &repo_dir,
            &cfg.branch,
            remote_commit.as_deref(),
            &merged_files,
            &deleted_paths,
            &commit_msg,
        ) {
            Ok(new_commit) => {
                // 更新基线哈希与本地文件时间戳（只记录受管域）
                let final_scoped = filter_remote_for_scope(&merged_files, include_local, cfg);
                state.base_hashes = final_scoped
                    .iter()
                    .map(|(k, v)| (k.clone(), sha256_hex(v)))
                    .collect();
                state.local_file_hashes = state.base_hashes.clone();
                state.local_file_updated_at = final_scoped
                    .keys()
                    .filter_map(|k| next_file_updated_at.get(k).map(|&ts| (k.clone(), ts)))
                    .collect();
                state.pending_conflicts.clear();
                state.resolutions.clear();
                state.last_synced_commit = Some(new_commit.clone());
                state.last_remote_commit = Some(new_commit.clone());
                state.last_synced_at = Some(now);
                state.save(&s.dirs.sync_state_path())?;
                s.emit(
                    "sync.status_changed",
                    json!({"what": "pushed", "commit": new_commit}),
                );
                return Ok(SyncPushResult {
                    pushed: true,
                    commit: Some(new_commit),
                    pushed_files: plan.local_ahead,
                    auto_merged_remote_files: auto_merged,
                    conflicts: Vec::new(),
                });
            }
            Err(SyncError::NonFastForward) => {
                // 并发推送碰撞：自动循环重拉并重跑三方判定
                continue;
            }
            Err(e) => return Err(e),
        }
    }

    Err(SyncError::NonFastForward)
}

/// 逐项记录冲突裁决（`keep_local` / `accept_remote`），严禁盲目全覆盖。
pub(crate) async fn sync_resolve(
    s: &Arc<Shared>,
    path: &str,
    choice: SyncResolutionChoice,
) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let trimmed = path.trim();
    if trimmed.is_empty() || is_hard_excluded(trimmed) {
        return Err(SyncError::ExcludedPath(trimmed.to_string()));
    }
    let mut state = SyncState::load(&s.dirs.sync_state_path());
    if !state.pending_conflicts.iter().any(|c| c.path == trimmed) {
        return Err(SyncError::Invalid(format!(
            "路径 `{trimmed}` 不在当前待裁决冲突列表中"
        )));
    }
    let res = match choice {
        SyncResolutionChoice::AcceptRemote => ConflictResolution::AcceptRemote,
        SyncResolutionChoice::KeepLocal | _ => ConflictResolution::KeepLocal,
    };
    state.resolutions.insert(trimmed.to_string(), res);
    state.pending_conflicts.retain(|c| c.path != trimmed);
    state.save(&s.dirs.sync_state_path())?;
    s.emit(
        "sync.status_changed",
        json!({"what": "resolved", "path": trimmed}),
    );
    sync_status(s)
}

// ------------------------------------------------------------------ Axum HTTP 处理器

async fn api_status(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_status(&s).map(Json).map_err(sync_err_to_admin)
}

async fn api_put_config(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncConfigDto>,
) -> Result<Json<SyncConfigUpdateResponse>, AdminError> {
    update_sync_config(&s, req)
        .map(Json)
        .map_err(sync_err_to_admin)
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[serde(default)]
    include_secrets: bool,
}

async fn api_export(
    State(s): State<Arc<Shared>>,
    Query(q): Query<ExportQuery>,
) -> Result<Json<SyncGatewaySnapshot>, AdminError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).map_err(sync_err_to_admin)?;
    export_gateway_snapshot(&s, &cfg, q.include_secrets)
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_import(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncGatewaySnapshot>,
) -> Result<Json<SyncImportResult>, AdminError> {
    import_gateway_snapshot(&s, &req)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_fetch(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_fetch(&s).map(Json).map_err(sync_err_to_admin)
}

async fn api_pull(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPullRequest>,
) -> Result<Json<SyncPullResult>, AdminError> {
    sync_pull(&s, req.apply)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_push(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPushRequest>,
) -> Result<Json<SyncPushResult>, AdminError> {
    sync_push(&s, req.message.as_deref())
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_resolve(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncResolveRequest>,
) -> Result<Json<SyncStatus>, AdminError> {
    sync_resolve(&s, &req.path, req.choice)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

/// 后台周期性检查与自动双向同步轮询（`auto_sync = true` 执行双向同步，否则只读 `git fetch`）。
pub(crate) async fn background_fetch_loop(s: Arc<Shared>) {
    let stop = super::shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
    tick.tick().await;
    let mut elapsed_mins: u32 = 0;
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let Ok(cfg) = SyncConfig::load(&s.dirs.sync_config_path()) else {
                    continue;
                };
                if !cfg.enabled || cfg.remote_url.trim().is_empty() || cfg.auto_fetch_interval_mins == 0 {
                    elapsed_mins = 0;
                    continue;
                }
                elapsed_mins = elapsed_mins.saturating_add(1);
                if elapsed_mins >= cfg.auto_fetch_interval_mins {
                    elapsed_mins = 0;
                    if cfg.auto_sync {
                        let _ = sync_auto_cycle(&s).await;
                    } else {
                        let shared = Arc::clone(&s);
                        let _ = tokio::task::spawn_blocking(move || sync_fetch(&shared)).await;
                    }
                }
            }
        }
    }
}
