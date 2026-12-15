//! 跨设备配置与四维 Profile 私有 Git 同步协调器及管理 API（11-cross-device-sync.md、ADR-0025（取代原 ADR-0007））。
//!
//! - 严格遵守单写者边界（11-cross-device-sync.md 的「规则」一节）：通过 `export_gateway_snapshot` / `import_gateway_snapshot`
//!   与 `Shared`（唯一 `gateway.json` 写者）交换规范 JSON；
//! - 严禁同步 `instance_id`、`trust-ledger.toml`、`master.key`、`admin_keys`、插件二进制或窗口像素坐标；
//! - 冲突时严格暂停，绝不静默覆写；遇到远端修改不同文件导致 non-fast-forward 时自动无冲突合并；
//! - 远端无头模式下自动原样保留仓库中已有的 `local/` 子树。

mod http;
mod local;
mod plugin_transport;
mod snapshot;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::json;
use zenpie_api::{
    SyncConfigDto, SyncConfigUpdateResponse, SyncConflictItem,
    SyncConflictPolicy as ApiSyncConflictPolicy, SyncGatewaySnapshot, SyncPullResult,
    SyncPushResult, SyncResolutionChoice, SyncStatus, SyncTestRequest, SyncTestResult,
};
use zenpie_x::sync::plan::{format_repo_slug, parse_repo_slug};
use zenpie_x::sync::{
    ConflictEntry, ConflictResolution, PathContext, SecretsEnvelope, SyncConfig,
    SyncConflictPolicy as CoreSyncConflictPolicy, SyncError, SyncKey, SyncLock, SyncManifest,
    SyncState, canonical_json_bytes, is_hard_excluded, normalize_lf, sha256_hex,
};
use zenpie_x::{atomic_write_restricted, now_unix_secs, remove_if_exists};

pub(crate) use self::http::admin_routes;
use self::local::{
    effective_base_hashes, export_local_files, extract_pending_agent_active,
    filter_remote_for_scope, has_local_domain_data, import_local_files, parse_remote_manifest,
    refresh_local_timestamps, remote_has_enabled_local_domain,
};
pub(crate) use self::snapshot::{
    export_gateway_snapshot, export_gateway_snapshot_with_pending, import_gateway_snapshot,
};
use super::Shared;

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

fn config_to_dto(cfg: &SyncConfig, key: Option<&SyncKey>, has_git_token: bool) -> SyncConfigDto {
    let (github_owner, github_repo) = parse_repo_slug(&cfg.remote_url).unwrap_or_default();
    SyncConfigDto {
        enabled: cfg.enabled,
        remote_url: cfg.remote_url.clone(),
        github_owner,
        github_repo,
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
        git_token: None,
        clear_git_token: false,
        has_git_token,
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

fn save_git_token(s: &Shared, token: &str) -> Result<(), SyncError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if !trimmed.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(SyncError::Invalid(
            "GitHub 上传 Token 格式无效（不能包含空格或换行）".into(),
        ));
    }
    atomic_write_restricted(
        &s.dirs.sync_git_token_path(),
        format!("{trimmed}\n").as_bytes(),
    )
    .map_err(|e| SyncError::Io(e.to_string()))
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

/// 读取当前同步状态（不发起网络请求、不派生外部子进程，首帧零阻塞）。
pub(crate) async fn sync_status(s: &Shared) -> Result<SyncStatus, SyncError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let state = SyncState::load(&s.dirs.sync_state_path());
    let key = load_sync_key(s).ok().flatten();
    let has_token = load_git_token(s).is_some();
    let backend = plugin_transport::discover_sync_backend(s).await;
    let git_available = backend.is_some();
    let git_version = backend.as_ref().map(|b| b.label.clone());
    let sync_plugin_id = backend.as_ref().map(|b| b.plugin_id.clone());
    let sync_plugin_name = backend.as_ref().map(|b| b.label.clone());
    let backend_ui = backend
        .as_ref()
        .and_then(|b| b.ui_hints.clone())
        .map(Box::new);

    let (local_ahead, remote_ahead, converged, conflicts) =
        if cfg.enabled && backend.as_ref().is_some_and(|b| b.plan_merge) {
            let remote_full = match (backend.as_ref(), state.last_remote_commit.as_deref()) {
                (Some(b), Some(c)) => plugin_transport::read_tree(s, b, &cfg, None, c, true)
                    .await
                    .unwrap_or_default(),
                _ => BTreeMap::new(),
            };
            let include_local = has_local_domain_data(s, &cfg)
                || remote_has_enabled_local_domain(&remote_full, &cfg);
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
            let eff_base = effective_base_hashes(&state, &local_files, sync_plugin_id.as_deref());
            let (plan, _) = plugin_transport::plan_merge(
                s,
                backend.as_ref(),
                plugin_transport::MergeInputs {
                    base_hashes: &eff_base,
                    local_files: &local_files,
                    remote_files: &remote_scoped,
                    resolutions: &state.resolutions,
                    policy: CoreSyncConflictPolicy::Manual,
                    local_updated_at: &state.local_file_updated_at,
                    remote_manifest: None,
                },
            )
            .await?;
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
        sync_plugin_id,
        sync_plugin_name,
        config: config_to_dto(&cfg, key.as_ref(), has_token),
        last_synced_commit: state.last_synced_commit,
        last_synced_at: state.last_synced_at,
        last_remote_commit: state.last_remote_commit,
        local_ahead,
        remote_ahead,
        converged,
        conflicts,
        pending_install_plugins: state.pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
        backend_ui,
    })
}

/// 更新 `config/sync.toml`、可选 `SyncKey` 与可选 GitHub 上传 Token。
pub(crate) fn update_sync_config(
    s: &Shared,
    req: SyncConfigDto,
) -> Result<SyncConfigUpdateResponse, SyncError> {
    let mut cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let prev_remote = cfg.remote_url.clone();
    let prev_branch = cfg.branch.clone();
    cfg.enabled = req.enabled;
    let owner_in = req.github_owner.trim();
    let repo_in = req.github_repo.trim();
    let raw_remote = req.remote_url.trim();
    cfg.remote_url = if !owner_in.is_empty() || !repo_in.is_empty() {
        format_repo_slug(owner_in, repo_in)
            .ok_or_else(|| SyncError::Invalid("请填写合法的远程仓库标识（owner/repo）".into()))?
    } else if raw_remote.is_empty() {
        String::new()
    } else if let Some((po, pr)) = parse_repo_slug(raw_remote) {
        format!("{po}/{pr}")
    } else {
        raw_remote.to_string()
    };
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

    if req.clear_git_token {
        let _ = remove_if_exists(&s.dirs.sync_git_token_path());
    }
    if let Some(tok) = req.git_token.as_deref().filter(|t| !t.trim().is_empty()) {
        save_git_token(s, tok)?;
    }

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
    let has_token = load_git_token(s).is_some();
    s.emit("sync.status_changed", json!({"what": "config.updated"}));
    Ok(SyncConfigUpdateResponse {
        config: config_to_dto(&cfg, active_key.as_ref(), has_token),
        generated_sync_key,
    })
}

/// 测试目标私有仓库与上传 Token 连通性。
pub(crate) async fn sync_test(
    s: &Shared,
    req: SyncTestRequest,
) -> Result<SyncTestResult, SyncError> {
    let backend = plugin_transport::require_sync_backend(s).await?;
    let saved_cfg = SyncConfig::load(&s.dirs.sync_config_path()).unwrap_or_default();
    let token_override = req
        .git_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let token = token_override.or_else(|| load_git_token(s));
    let remote_url = if !req.remote_url.trim().is_empty() {
        req.remote_url.trim().to_string()
    } else if req.github_owner.trim().is_empty() && req.github_repo.trim().is_empty() {
        saved_cfg.remote_url.clone()
    } else {
        String::new()
    };
    let branch = if req.branch.trim().is_empty() {
        saved_cfg.branch
    } else {
        req.branch
    };
    plugin_transport::test_connection(
        s,
        &backend,
        &req.github_owner,
        &req.github_repo,
        &remote_url,
        &branch,
        token.as_deref(),
    )
    .await
}

/// 只读拉取远端元数据并刷新三方哈希差异，绝不改写任何本地配置文件。
pub(crate) async fn sync_fetch(s: &Shared) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let backend = plugin_transport::require_sync_backend(s).await?;
    let token = load_git_token(s);
    let remote_commit = plugin_transport::fetch_head(s, &backend, &cfg, token.as_deref()).await?;

    let mut state = SyncState::load(&s.dirs.sync_state_path());
    state.last_remote_commit = remote_commit.clone();

    let key = load_sync_key(s)?;
    let remote_full = match &remote_commit {
        Some(c) => {
            plugin_transport::read_tree(s, &backend, &cfg, token.as_deref(), c, false).await?
        }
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
    refresh_local_timestamps(
        &mut state,
        &local_files,
        now_unix_secs(),
        Some(&backend.plugin_id),
    );
    let eff_base = effective_base_hashes(&state, &local_files, Some(&backend.plugin_id));
    let (plan, _) = plugin_transport::plan_merge(
        s,
        Some(&backend),
        plugin_transport::MergeInputs {
            base_hashes: &eff_base,
            local_files: &local_files,
            remote_files: &remote_scoped,
            resolutions: &state.resolutions,
            policy: CoreSyncConflictPolicy::Manual,
            local_updated_at: &state.local_file_updated_at,
            remote_manifest: None,
        },
    )
    .await?;
    state.pending_conflicts = plan.conflicts;
    state.save(&s.dirs.sync_state_path())?;

    s.emit("sync.status_changed", json!({"what": "fetched"}));
    sync_status(s).await
}

/// 预览或应用无冲突的远端变更（`apply = false` 仅预览，`apply = true` 导入并更新基线）。
pub(crate) async fn sync_pull(s: &Arc<Shared>, apply: bool) -> Result<SyncPullResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let backend = plugin_transport::require_sync_backend(s).await?;
    let token = load_git_token(s);
    let remote_commit = plugin_transport::fetch_head(s, &backend, &cfg, token.as_deref()).await?;
    let remote_full = match &remote_commit {
        Some(c) => {
            plugin_transport::read_tree(s, &backend, &cfg, token.as_deref(), c, false).await?
        }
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
    refresh_local_timestamps(&mut state, &local_files, now, Some(&backend.plugin_id));

    // 在应用任何变更前优先校验 SyncKey 指纹与密文完整性（严格 fail-closed，11-cross-device-sync.md 的「规则」一节）
    let decrypted_secrets = if apply {
        verify_and_open_remote_secrets(&remote_full, &cfg, key.as_ref())?
    } else {
        BTreeMap::new()
    };

    let eff_base = effective_base_hashes(&state, &local_files, Some(&backend.plugin_id));
    let (plan, auto_resolutions) = plugin_transport::plan_merge(
        s,
        Some(&backend),
        plugin_transport::MergeInputs {
            base_hashes: &eff_base,
            local_files: &local_files,
            remote_files: &remote_scoped,
            resolutions: &state.resolutions,
            policy: cfg.conflict_policy,
            local_updated_at: &state.local_file_updated_at,
            remote_manifest: remote_manifest.as_ref(),
        },
    )
    .await?;
    if apply {
        for (path, choice) in auto_resolutions {
            if choice == ConflictResolution::KeepLocal {
                state.resolutions.insert(path, choice);
            }
        }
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

    let secrets_remote_ahead = plan
        .remote_ahead
        .iter()
        .any(|p| p == "secrets/secrets.enc.json");
    let imported = apply_remote_ahead_files(
        s,
        &plan.remote_ahead,
        &remote_scoped,
        if secrets_remote_ahead {
            decrypted_secrets
        } else {
            BTreeMap::new()
        },
        &state.pending_agent_active,
    )
    .await?;
    let mut applied_files = imported.applied_files;
    let pending_sync_agents = imported.pending_sync_agents;
    let pending_install_plugins = imported.pending_install_plugins;
    let next_pending_agent_active = imported.next_pending_agent_active;
    if remote_scoped.contains_key("secrets/secrets.enc.json") && secrets_remote_ahead {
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
    let backend = plugin_transport::require_sync_backend(s).await?;
    let token = load_git_token(s);

    let mut state = SyncState::load(&s.dirs.sync_state_path());

    for _attempt in 0..3 {
        let now = now_unix_secs();
        let remote_commit =
            plugin_transport::fetch_head(s, &backend, cfg, token.as_deref()).await?;
        state.last_remote_commit = remote_commit.clone();
        let remote_full = match &remote_commit {
            Some(c) => {
                plugin_transport::read_tree(s, &backend, cfg, token.as_deref(), c, false).await?
            }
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
        refresh_local_timestamps(&mut state, &local_files, now, Some(&backend.plugin_id));
        let eff_base = effective_base_hashes(&state, &local_files, Some(&backend.plugin_id));
        let (plan, _) = plugin_transport::plan_merge(
            s,
            Some(&backend),
            plugin_transport::MergeInputs {
                base_hashes: &eff_base,
                local_files: &local_files,
                remote_files: &remote_scoped,
                resolutions: &state.resolutions,
                policy: cfg.conflict_policy,
                local_updated_at: &state.local_file_updated_at,
                remote_manifest: remote_manifest.as_ref(),
            },
        )
        .await?;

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

        // 若远端在其他互不冲突的文件上领先，先安全合并导入本机，再合并进本次提交（11-cross-device-sync.md 的「冲突怎么处理」一节）
        let mut auto_merged = Vec::new();
        if !plan.remote_ahead.is_empty() {
            let decrypted = verify_and_open_remote_secrets(&remote_full, cfg, key)?;
            let secrets_remote_ahead = plan
                .remote_ahead
                .iter()
                .any(|p| p == "secrets/secrets.enc.json");
            let imported = apply_remote_ahead_files(
                s,
                &plan.remote_ahead,
                &remote_scoped,
                if secrets_remote_ahead {
                    decrypted
                } else {
                    BTreeMap::new()
                },
                &state.pending_agent_active,
            )
            .await?;
            if !imported.pending_sync_agents.is_empty() {
                let mut merged: BTreeSet<String> = state.pending_sync_agents.into_iter().collect();
                merged.extend(imported.pending_sync_agents);
                state.pending_sync_agents = merged.into_iter().collect();
            }
            if imported.imported_gateway {
                state.pending_install_plugins = imported.pending_install_plugins;
                state.pending_agent_active = imported.next_pending_agent_active;
            }
            auto_merged = plan.remote_ahead.clone();
        }

        // 构造待写入仓库的完整合并视图：保留远端非本机管辖子树（例如无头模式保留 local/）
        let mut merged_files = remote_full.clone();
        for path in &plan.local_ahead {
            if let Some(bytes) = local_files.get(path) {
                merged_files.insert(path.clone(), bytes.clone());
            } else {
                merged_files.remove(path);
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

        match plugin_transport::commit_and_push(
            s,
            &backend,
            cfg,
            token.as_deref(),
            remote_commit.as_deref(),
            &merged_files,
            &commit_msg,
        )
        .await
        {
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
    sync_status(s).await
}

struct AppliedRemoteAhead {
    applied_files: Vec<String>,
    pending_sync_agents: Vec<String>,
    pending_install_plugins: Vec<String>,
    next_pending_agent_active: Vec<String>,
    imported_gateway: bool,
}

async fn apply_remote_ahead_files(
    s: &Arc<Shared>,
    remote_ahead: &[String],
    remote_scoped: &BTreeMap<String, Vec<u8>>,
    secrets_to_apply: BTreeMap<String, String>,
    current_pending_agent_active: &[String],
) -> Result<AppliedRemoteAhead, SyncError> {
    let mut gw_files = BTreeMap::new();
    let mut local_updates = BTreeMap::new();
    for path in remote_ahead {
        if let Some(bytes) = remote_scoped.get(path) {
            if path.starts_with("gateway/") {
                gw_files.insert(path.clone(), String::from_utf8_lossy(bytes).into_owned());
            } else if path.starts_with("local/") {
                local_updates.insert(path.clone(), bytes.clone());
            }
        }
    }

    let mut applied_files = Vec::new();
    let pending_sync_agents = if local_updates.is_empty() {
        Vec::new()
    } else {
        let path_ctx = PathContext::current(&s.dirs, None);
        let (local_applied, pending) = import_local_files(s, &local_updates, &path_ctx)?;
        applied_files.extend(local_applied);
        pending
    };

    let mut pending_install_plugins = Vec::new();
    let mut next_pending_agent_active = current_pending_agent_active.to_vec();
    let mut imported_gateway = false;
    if !gw_files.is_empty() || !secrets_to_apply.is_empty() {
        let had_desired = gw_files.contains_key("gateway/plugins-desired.json");
        let imp = import_gateway_snapshot(
            s,
            &SyncGatewaySnapshot {
                files: gw_files.clone(),
                secrets: secrets_to_apply,
            },
        )
        .await?;
        applied_files.extend(imp.applied_files);
        pending_install_plugins = imp.pending_install_plugins;
        imported_gateway = true;
        if had_desired {
            next_pending_agent_active =
                extract_pending_agent_active(&gw_files, &pending_install_plugins);
        }
    }

    Ok(AppliedRemoteAhead {
        applied_files,
        pending_sync_agents,
        pending_install_plugins,
        next_pending_agent_active,
        imported_gateway,
    })
}

/// 后台事件驱动同步调度：未启用同步时挂起等待专用 `sync_wake`（零磁盘轮询、零定时器唤醒、不受高频 SSE 流量干扰）；
/// 启用后按 `auto_fetch_interval_mins` 精确休眠并响应配置更新即时重算间隔。
pub(crate) async fn background_fetch_loop(s: Arc<Shared>) {
    let stop = super::shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    loop {
        let notified = s.sync_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let cfg = SyncConfig::load(&s.dirs.sync_config_path()).ok();
        let active_interval = cfg.as_ref().and_then(|c| {
            (c.enabled && !c.remote_url.trim().is_empty() && c.auto_fetch_interval_mins > 0)
                .then(|| std::time::Duration::from_secs(u64::from(c.auto_fetch_interval_mins) * 60))
        });

        let Some(wait_dur) = active_interval else {
            // 未开启同步：纯事件挂起，绝不定时读盘轮询
            tokio::select! {
                () = &mut stop => return,
                () = &mut notified => continue,
            }
        };

        let due = tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(wait_dur) => true,
            () = &mut notified => false,
        };
        if !due {
            continue;
        }
        if let Ok(latest) = SyncConfig::load(&s.dirs.sync_config_path())
            && latest.enabled
            && !latest.remote_url.trim().is_empty()
            && latest.auto_fetch_interval_mins > 0
        {
            if latest.auto_sync {
                let _ = sync_auto_cycle(&s).await;
            } else {
                let _ = sync_fetch(&s).await;
            }
        }
    }
}
