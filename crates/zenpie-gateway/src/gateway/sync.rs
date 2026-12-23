mod http;
mod install;
mod local;
mod local_agent_settings;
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
use zenpie_x::sync::plan::parse_repo_slug;
use zenpie_x::sync::{
    ConflictEntry, ConflictResolution, PathContext, SecretsEnvelope, SyncConfig,
    SyncConflictPolicy as CoreSyncConflictPolicy, SyncError, SyncKey, SyncLock, SyncManifest,
    SyncState, canonical_json_bytes, is_hard_excluded, normalize_lf, sha256_hex,
};
use zenpie_x::{atomic_write, atomic_write_restricted, now_unix_secs, remove_if_exists};

pub(crate) use self::http::admin_routes;
use self::local::{
    delete_local_files, effective_base_hashes, export_local_files, extract_pending_agent_active,
    filter_remote_for_scope, has_local_domain_data, import_local_files, parse_remote_manifest,
    refresh_local_timestamps, remote_has_enabled_local_domain,
};
pub(crate) use self::snapshot::{
    export_gateway_snapshot, export_gateway_snapshot_with_pending, import_gateway_snapshot,
};
use super::Shared;

const TOMBSTONE_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_MANIFEST_TOMBSTONES: usize = 256;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct ResolutionPin {
    local_hash: Option<String>,
    remote_hash: Option<String>,
}

fn load_resolution_pins(s: &Shared) -> BTreeMap<String, ResolutionPin> {
    let path = s
        .dirs
        .sync_state_path()
        .with_file_name("sync-resolution-pins.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| zenpie_x::json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_resolution_pins(s: &Shared, pins: &BTreeMap<String, ResolutionPin>) {
    let path = s
        .dirs
        .sync_state_path()
        .with_file_name("sync-resolution-pins.json");
    if pins.is_empty() {
        let _ = remove_if_exists(&path);
    } else if let Ok(val) = zenpie_x::json::to_value(pins) {
        let _ = atomic_write(&path, &canonical_json_bytes(&val));
    }
}

fn filter_pinned_resolutions(
    resolutions: &BTreeMap<String, ConflictResolution>,
    pins: &BTreeMap<String, ResolutionPin>,
    local_files: &BTreeMap<String, Vec<u8>>,
    remote_files: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, ConflictResolution> {
    resolutions
        .iter()
        .filter(|(p, _)| {
            pins.get(*p).is_some_and(|pin| {
                pin.local_hash == local_files.get(*p).map(|b| sha256_hex(b))
                    && pin.remote_hash == remote_files.get(*p).map(|b| sha256_hex(b))
            })
        })
        .map(|(k, &v)| (k.clone(), v))
        .collect()
}

fn config_to_dto(cfg: &SyncConfig, key: Option<&SyncKey>, has_git_token: bool) -> SyncConfigDto {
    let (github_owner, github_repo) = parse_repo_slug(&cfg.remote_url).unwrap_or_default();
    let conflict_policy = match cfg.conflict_policy {
        CoreSyncConflictPolicy::LatestWins => ApiSyncConflictPolicy::LatestWins,
        CoreSyncConflictPolicy::Manual => ApiSyncConflictPolicy::Manual,
    };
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
        conflict_policy,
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

fn load_git_token(s: &Shared) -> Option<String> {
    std::env::var("ZENPIE_SYNC_GIT_TOKEN")
        .ok()
        .or_else(|| std::fs::read_to_string(s.dirs.sync_git_token_path()).ok())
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

fn build_local_tree(
    s: &Shared,
    sync_cfg: &SyncConfig,
    sync_key: Option<&SyncKey>,
    existing_remote_secrets: Option<&SecretsEnvelope>,
    include_local_domain: bool,
    pending_agent_active: &[String],
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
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
        tree.extend(export_local_files(
            s,
            sync_cfg,
            &PathContext::current(&s.dirs, None),
        )?);
    }
    if sync_cfg.sync_secrets {
        let key = sync_key.ok_or_else(|| {
            SyncError::DecryptFailed(
                "已开启凭据同步（sync_secrets = true），但本机未配置 SyncKey".into(),
            )
        })?;
        let env = SecretsEnvelope::seal_map(key, &gw.secrets, existing_remote_secrets)?;
        let val = zenpie_x::json::to_value(&env).map_err(|e| SyncError::Invalid(e.to_string()))?;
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
    remote
        .get("secrets/secrets.enc.json")
        .map(|raw| {
            zenpie_x::json::from_slice(raw).map_err(|e| {
                SyncError::DecryptFailed(format!("secrets/secrets.enc.json 格式损坏：{e}"))
            })
        })
        .transpose()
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
    if let Some(fp) = parse_remote_manifest(remote).and_then(|m| m.sync_key_fingerprint) {
        key.verify_fingerprint(&fp)?;
    }
    env.open_map(key).map_err(SyncError::from)
}

struct SyncPlanCtx<'a> {
    cfg: &'a SyncConfig,
    key: Option<&'a SyncKey>,
    policy: CoreSyncConflictPolicy,
    ignore_errors: bool,
}

struct PlannedSync {
    now: u64,
    remote_commit: Option<String>,
    remote_full: BTreeMap<String, Vec<u8>>,
    remote_manifest: Option<SyncManifest>,
    include_local: bool,
    local_files: BTreeMap<String, Vec<u8>>,
    remote_scoped: BTreeMap<String, Vec<u8>>,
    plan: zenpie_x::sync::ThreeWayPlan,
    auto_resolutions: BTreeMap<String, ConflictResolution>,
}

async fn evaluate_plan(
    s: &Shared,
    backend: Option<&plugin_transport::SyncBackendPlugin>,
    ctx: &SyncPlanCtx<'_>,
    state: &mut SyncState,
    remote_full: BTreeMap<String, Vec<u8>>,
    refresh_ts: bool,
) -> Result<PlannedSync, SyncError> {
    let now = now_unix_secs();
    let include_local =
        has_local_domain_data(s, ctx.cfg) || remote_has_enabled_local_domain(&remote_full, ctx.cfg);
    let existing_secrets = if ctx.ignore_errors {
        parse_remote_secrets(&remote_full).ok().flatten()
    } else {
        parse_remote_secrets(&remote_full)?
    };
    let built = build_local_tree(
        s,
        ctx.cfg,
        ctx.key,
        existing_secrets.as_ref(),
        include_local,
        &state.pending_agent_active,
    );
    let local_files = if ctx.ignore_errors {
        built.unwrap_or_default()
    } else {
        built?
    };
    let remote_scoped = filter_remote_for_scope(&remote_full, include_local, ctx.cfg);
    let remote_manifest = parse_remote_manifest(&remote_full);
    let plugin_id = backend.map(|b| b.plugin_id.as_str());
    if refresh_ts {
        refresh_local_timestamps(state, &local_files, now, plugin_id);
    }
    let eff_base = effective_base_hashes(state, &local_files, &remote_scoped, plugin_id);
    let pins = load_resolution_pins(s);
    let active_res =
        filter_pinned_resolutions(&state.resolutions, &pins, &local_files, &remote_scoped);
    let (plan, auto_resolutions) = plugin_transport::plan_merge(
        s,
        backend,
        plugin_transport::MergeInputs {
            base_hashes: &eff_base,
            local_files: &local_files,
            remote_files: &remote_scoped,
            resolutions: &active_res,
            policy: ctx.policy,
            local_updated_at: &state.local_file_updated_at,
            remote_manifest: remote_manifest.as_ref(),
        },
    )
    .await?;
    Ok(PlannedSync {
        now,
        remote_commit: state.last_remote_commit.clone(),
        remote_full,
        remote_manifest,
        include_local,
        local_files,
        remote_scoped,
        plan,
        auto_resolutions,
    })
}

async fn load_active_backend(
    s: &Shared,
    cfg: &SyncConfig,
) -> Result<(plugin_transport::SyncBackendPlugin, Option<String>), SyncError> {
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    Ok((
        plugin_transport::require_sync_backend(s).await?,
        load_git_token(s),
    ))
}

async fn fetch_and_plan(
    s: &Shared,
    backend: &plugin_transport::SyncBackendPlugin,
    ctx: &SyncPlanCtx<'_>,
    token: Option<&str>,
    state: &mut SyncState,
) -> Result<PlannedSync, SyncError> {
    let remote_commit = plugin_transport::fetch_head(s, backend, ctx.cfg, token).await?;
    let remote_full = match &remote_commit {
        Some(c) => plugin_transport::read_tree(s, backend, ctx.cfg, token, c, false).await?,
        None => BTreeMap::new(),
    };
    state.last_remote_commit = remote_commit;
    evaluate_plan(s, Some(backend), ctx, state, remote_full, true).await
}

fn record_remote_path_in_state(
    state: &mut SyncState,
    path: &str,
    remote_scoped: &BTreeMap<String, Vec<u8>>,
    remote_manifest: Option<&SyncManifest>,
    now: u64,
) {
    if let Some(bytes) = remote_scoped.get(path) {
        let h = sha256_hex(bytes);
        state.base_hashes.insert(path.to_string(), h.clone());
        state.local_file_hashes.insert(path.to_string(), h);
        let rts = remote_manifest
            .and_then(|m| m.file_updated_at.get(path).copied().or(Some(m.updated_at)))
            .unwrap_or(now);
        state.local_file_updated_at.insert(path.to_string(), rts);
    } else {
        state.base_hashes.remove(path);
        state.local_file_hashes.remove(path);
        state.local_file_updated_at.remove(path);
    }
}

fn build_manifest_timestamps(
    merged_files: &BTreeMap<String, Vec<u8>>,
    local_ahead: &[String],
    initial_commit: bool,
    local_updated_at: &BTreeMap<String, u64>,
    remote_manifest: Option<&SyncManifest>,
    now: u64,
) -> BTreeMap<String, u64> {
    let prev_ts = remote_manifest.map(|m| &m.file_updated_at);
    let prev_updated_at = remote_manifest.map_or(0, |m| m.updated_at);
    let local_set: BTreeSet<&str> = local_ahead.iter().map(String::as_str).collect();
    let local_ts = |p: &String| {
        local_updated_at
            .get(p)
            .copied()
            .filter(|&t| t > 0)
            .unwrap_or(now)
    };
    let mut out: BTreeMap<String, u64> = merged_files
        .keys()
        .filter(|p| p.as_str() != "manifest.json")
        .map(|p| {
            let ts = if local_set.contains(p.as_str()) || initial_commit {
                local_ts(p)
            } else {
                prev_ts
                    .and_then(|m| m.get(p).copied())
                    .unwrap_or(prev_updated_at)
            };
            (p.clone(), ts)
        })
        .collect();
    let cutoff = now.saturating_sub(TOMBSTONE_RETENTION_SECS);
    let mut tombstones: Vec<(String, u64)> = local_ahead
        .iter()
        .filter(|p| p.as_str() != "manifest.json" && !merged_files.contains_key(*p))
        .map(|p| (p.clone(), local_ts(p)))
        .chain(
            prev_ts
                .into_iter()
                .flat_map(|m| m.iter())
                .filter(|&(p, &ts)| {
                    p != "manifest.json"
                        && !merged_files.contains_key(p)
                        && ts >= cutoff
                        && !local_set.contains(p.as_str())
                })
                .map(|(p, &ts)| (p.clone(), ts)),
        )
        .collect();
    tombstones.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    tombstones.truncate(MAX_MANIFEST_TOMBSTONES);
    out.extend(tombstones);
    out
}

fn finalize_synced_state(
    s: &Shared,
    state: &mut SyncState,
    commit: Option<String>,
    now: u64,
    pins: Option<&BTreeMap<String, ResolutionPin>>,
) -> Result<(), SyncError> {
    state.pending_conflicts.clear();
    if pins.is_none() {
        state.resolutions.clear();
    }
    state.last_synced_commit = commit;
    state.last_synced_at = Some(now);
    state.save(&s.dirs.sync_state_path())?;
    save_resolution_pins(s, pins.unwrap_or(&BTreeMap::new()));
    Ok(())
}

pub(crate) async fn sync_status(s: &Shared) -> Result<SyncStatus, SyncError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let mut state = SyncState::load(&s.dirs.sync_state_path());
    let key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())
        .ok()
        .flatten();
    let has_token = load_git_token(s).is_some();
    let backend = plugin_transport::discover_sync_backend(s).await;

    let (local_ahead, remote_ahead, converged, conflicts) =
        if cfg.enabled && backend.as_ref().is_some_and(|b| b.plan_merge) {
            let remote_full = match (backend.as_ref(), state.last_remote_commit.as_deref()) {
                (Some(b), Some(c)) => plugin_transport::read_tree(s, b, &cfg, None, c, true)
                    .await
                    .unwrap_or_default(),
                _ => BTreeMap::new(),
            };
            let ctx = SyncPlanCtx {
                cfg: &cfg,
                key: key.as_ref(),
                policy: cfg.conflict_policy,
                ignore_errors: true,
            };
            let planned =
                evaluate_plan(s, backend.as_ref(), &ctx, &mut state, remote_full, true).await?;
            let conflicts = planned.plan.conflicts.iter().map(conflict_to_api).collect();
            (
                planned.plan.local_ahead,
                planned.plan.remote_ahead,
                planned.plan.converged,
                conflicts,
            )
        } else {
            let conflicts = if matches!(cfg.conflict_policy, CoreSyncConflictPolicy::Manual) {
                state
                    .pending_conflicts
                    .iter()
                    .map(conflict_to_api)
                    .collect()
            } else {
                Vec::new()
            };
            (Vec::new(), Vec::new(), Vec::new(), conflicts)
        };

    Ok(SyncStatus {
        enabled: cfg.enabled,
        git_available: backend.is_some(),
        git_version: backend.as_ref().map(|b| b.label.clone()),
        sync_plugin_id: backend.as_ref().map(|b| b.plugin_id.clone()),
        sync_plugin_name: backend.as_ref().map(|b| b.label.clone()),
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
        backend_ui: backend.and_then(|b| b.ui_hints).map(Box::new),
    })
}

pub(crate) fn update_sync_config(
    s: &Shared,
    req: SyncConfigDto,
) -> Result<SyncConfigUpdateResponse, SyncError> {
    let mut cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let prev_remote = cfg.remote_url.clone();
    let prev_branch = cfg.branch.clone();
    cfg.enabled = req.enabled;
    let raw_remote = req.remote_url.trim();
    cfg.remote_url = if raw_remote.is_empty() {
        String::new()
    } else if let Some((po, pr)) = parse_repo_slug(raw_remote) {
        format!("{po}/{pr}")
    } else {
        return Err(SyncError::Invalid(
            "认不出这个仓库地址，请粘贴 owner/repo、github.com/owner/repo 或完整链接".into(),
        ));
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
    cfg.conflict_policy = match req.conflict_policy {
        ApiSyncConflictPolicy::Manual => CoreSyncConflictPolicy::Manual,
        ApiSyncConflictPolicy::LatestWins | _ => CoreSyncConflictPolicy::LatestWins,
    };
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
    let mut active_key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())?;
    let next_key = if let Some(phrase) = req
        .sync_key_phrase
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    {
        Some(SyncKey::from_recovery_phrase(phrase)?)
    } else if req.generate_sync_key {
        let fresh = SyncKey::generate()?;
        generated_sync_key = Some(fresh.to_recovery_phrase());
        Some(fresh)
    } else {
        None
    };
    if let Some(k) = next_key {
        k.save_to_file(&s.dirs.sync_key_path())?;
        active_key = Some(k);
    }

    cfg.save(&s.dirs.sync_config_path())?;
    if prev_remote != cfg.remote_url || prev_branch != cfg.branch {
        let prev = SyncState::load(&s.dirs.sync_state_path());
        let _ = SyncState {
            pending_install_plugins: prev.pending_install_plugins,
            pending_sync_agents: prev.pending_sync_agents,
            ..SyncState::default()
        }
        .save(&s.dirs.sync_state_path());
        save_resolution_pins(s, &BTreeMap::new());
    }
    s.emit("sync.status_changed", json!({"what": "config.updated"}));
    Ok(SyncConfigUpdateResponse {
        config: config_to_dto(&cfg, active_key.as_ref(), load_git_token(s).is_some()),
        generated_sync_key,
    })
}

pub(crate) async fn sync_test(
    s: &Shared,
    req: SyncTestRequest,
) -> Result<SyncTestResult, SyncError> {
    let backend = plugin_transport::require_sync_backend(s).await?;
    let saved = SyncConfig::load(&s.dirs.sync_config_path()).unwrap_or_default();
    let token = req
        .git_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| load_git_token(s));
    let target = req.remote_url.trim();
    let target = if target.is_empty() {
        &saved.remote_url
    } else {
        target
    };
    let branch = if req.branch.trim().is_empty() {
        &saved.branch
    } else {
        &req.branch
    };
    plugin_transport::test_connection(s, &backend, target, branch, token.as_deref()).await
}

pub(crate) async fn sync_fetch(s: &Shared) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let (backend, token) = load_active_backend(s, &cfg).await?;
    let mut state = SyncState::load(&s.dirs.sync_state_path());
    let key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())?;
    let ctx = SyncPlanCtx {
        cfg: &cfg,
        key: key.as_ref(),
        policy: cfg.conflict_policy,
        ignore_errors: true,
    };
    let planned = fetch_and_plan(s, &backend, &ctx, token.as_deref(), &mut state).await?;
    state.pending_conflicts = planned.plan.conflicts;
    state.save(&s.dirs.sync_state_path())?;
    s.emit("sync.status_changed", json!({"what": "fetched"}));
    sync_status(s).await
}

pub(crate) async fn sync_pull(s: &Arc<Shared>, apply: bool) -> Result<SyncPullResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let (backend, token) = load_active_backend(s, &cfg).await?;
    let mut state = SyncState::load(&s.dirs.sync_state_path());
    let key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())?;
    let ctx = SyncPlanCtx {
        cfg: &cfg,
        key: key.as_ref(),
        policy: cfg.conflict_policy,
        ignore_errors: false,
    };
    let PlannedSync {
        now,
        remote_commit,
        remote_full,
        remote_manifest,
        local_files,
        remote_scoped,
        plan,
        auto_resolutions,
        ..
    } = fetch_and_plan(s, &backend, &ctx, token.as_deref(), &mut state).await?;

    let decrypted_secrets = if apply {
        verify_and_open_remote_secrets(&remote_full, &cfg, key.as_ref())?
    } else {
        BTreeMap::new()
    };

    let mut pins = load_resolution_pins(s);
    if apply {
        for (path, choice) in auto_resolutions {
            if choice == ConflictResolution::KeepLocal {
                state.resolutions.insert(path.clone(), choice);
                pins.insert(
                    path.clone(),
                    ResolutionPin {
                        local_hash: local_files.get(&path).map(|b| sha256_hex(b)),
                        remote_hash: remote_scoped.get(&path).map(|b| sha256_hex(b)),
                    },
                );
            }
        }
    }
    if !apply || !plan.conflicts.is_empty() {
        let conflicts = plan.conflicts.iter().map(conflict_to_api).collect();
        state.pending_conflicts = plan.conflicts;
        state.save(&s.dirs.sync_state_path())?;
        return Ok(SyncPullResult {
            applied: false,
            commit: remote_commit,
            applied_files: Vec::new(),
            remote_ahead: plan.remote_ahead,
            conflicts,
            pending_install_plugins: state.pending_install_plugins,
            pending_sync_agents: state.pending_sync_agents,
        });
    }

    let secrets_remote_ahead = plan
        .remote_ahead
        .iter()
        .any(|p| p == "secrets/secrets.enc.json");
    let mut applied_files = apply_remote_ahead_files(
        s,
        &mut state,
        &plan.remote_ahead,
        &remote_scoped,
        if secrets_remote_ahead {
            decrypted_secrets
        } else {
            BTreeMap::new()
        },
    )
    .await?;
    if remote_scoped.contains_key("secrets/secrets.enc.json") && secrets_remote_ahead {
        applied_files.push("secrets/secrets.enc.json".into());
    }

    for path in plan.remote_ahead.iter().chain(plan.converged.iter()) {
        record_remote_path_in_state(
            &mut state,
            path,
            &remote_scoped,
            remote_manifest.as_ref(),
            now,
        );
        state.resolutions.remove(path);
        pins.remove(path);
    }
    finalize_synced_state(s, &mut state, remote_commit.clone(), now, Some(&pins))?;
    s.emit("sync.status_changed", json!({"what": "pulled"}));

    Ok(SyncPullResult {
        applied: true,
        commit: remote_commit,
        applied_files,
        remote_ahead: plan.remote_ahead,
        conflicts: Vec::new(),
        pending_install_plugins: state.pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
    })
}

pub(crate) async fn sync_push(
    s: &Arc<Shared>,
    message: Option<&str>,
) -> Result<SyncPushResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())?;
    sync_push_with_cfg(s, &cfg, key.as_ref(), message, false).await
}

pub(crate) async fn sync_auto_cycle(s: &Arc<Shared>) -> Result<SyncPushResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let mut cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let key = SyncKey::load_from_env_or_file(&s.dirs.sync_key_path())
        .ok()
        .flatten();
    let preserve_remote_fp = cfg.sync_secrets && key.is_none();
    if preserve_remote_fp {
        cfg.sync_secrets = false;
        tracing::debug!("SyncKey 未解锁，后台自动同步本次跳过凭据变更，仅同步非敏感配置");
    }
    sync_push_with_cfg(s, &cfg, key.as_ref(), None, preserve_remote_fp).await
}

async fn sync_push_with_cfg(
    s: &Arc<Shared>,
    cfg: &SyncConfig,
    key: Option<&SyncKey>,
    message: Option<&str>,
    preserve_remote_fp: bool,
) -> Result<SyncPushResult, SyncError> {
    let (backend, token) = load_active_backend(s, cfg).await?;
    let ctx = SyncPlanCtx {
        cfg,
        key,
        policy: cfg.conflict_policy,
        ignore_errors: false,
    };
    let mut state = SyncState::load(&s.dirs.sync_state_path());

    for _attempt in 0..3 {
        let PlannedSync {
            now,
            remote_commit,
            remote_full,
            remote_manifest,
            include_local,
            local_files,
            remote_scoped,
            plan,
            ..
        } = fetch_and_plan(s, &backend, &ctx, token.as_deref(), &mut state).await?;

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

        let secrets_remote_ahead = plan
            .remote_ahead
            .iter()
            .any(|p| p == "secrets/secrets.enc.json");
        let decrypted_for_remote = if secrets_remote_ahead {
            verify_and_open_remote_secrets(&remote_full, cfg, key)?
        } else {
            BTreeMap::new()
        };

        if plan.local_ahead.is_empty() && remote_commit.is_some() {
            apply_remote_ahead_files(
                s,
                &mut state,
                &plan.remote_ahead,
                &remote_scoped,
                decrypted_for_remote,
            )
            .await?;
            for path in remote_scoped.keys().chain(plan.remote_ahead.iter()) {
                record_remote_path_in_state(
                    &mut state,
                    path,
                    &remote_scoped,
                    remote_manifest.as_ref(),
                    now,
                );
            }
            finalize_synced_state(s, &mut state, remote_commit.clone(), now, None)?;
            if !plan.remote_ahead.is_empty() {
                s.emit("sync.status_changed", json!({"what": "pulled"}));
            }
            return Ok(SyncPushResult {
                pushed: false,
                commit: remote_commit,
                pushed_files: Vec::new(),
                auto_merged_remote_files: plan.remote_ahead,
                conflicts: Vec::new(),
            });
        }

        let mut merged_files = remote_full;
        for path in &plan.local_ahead {
            if let Some(bytes) = local_files.get(path) {
                merged_files.insert(path.clone(), bytes.clone());
            } else {
                merged_files.remove(path);
            }
        }
        if remote_commit.is_none() {
            merged_files.extend(local_files);
        }

        let next_file_updated_at = build_manifest_timestamps(
            &merged_files,
            &plan.local_ahead,
            remote_commit.is_none(),
            &state.local_file_updated_at,
            remote_manifest.as_ref(),
            now,
        );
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
            zenpie_x::json::to_value(&manifest).map_err(|e| SyncError::Invalid(e.to_string()))?;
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
                apply_remote_ahead_files(
                    s,
                    &mut state,
                    &plan.remote_ahead,
                    &remote_scoped,
                    decrypted_for_remote,
                )
                .await?;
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
                state.last_remote_commit = Some(new_commit.clone());
                finalize_synced_state(s, &mut state, Some(new_commit.clone()), now, None)?;
                s.emit(
                    "sync.status_changed",
                    json!({"what": "pushed", "commit": new_commit}),
                );
                return Ok(SyncPushResult {
                    pushed: true,
                    commit: Some(new_commit),
                    pushed_files: plan.local_ahead,
                    auto_merged_remote_files: plan.remote_ahead,
                    conflicts: Vec::new(),
                });
            }
            Err(SyncError::NonFastForward) => continue,
            Err(e) => return Err(e),
        }
    }

    Err(SyncError::NonFastForward)
}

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
    let Some(conflict) = state
        .pending_conflicts
        .iter()
        .find(|c| c.path == trimmed)
        .cloned()
    else {
        return Err(SyncError::Invalid(format!(
            "路径 `{trimmed}` 不在当前待裁决冲突列表中"
        )));
    };
    let res = match choice {
        SyncResolutionChoice::AcceptRemote => ConflictResolution::AcceptRemote,
        SyncResolutionChoice::KeepLocal | _ => ConflictResolution::KeepLocal,
    };
    state.resolutions.insert(trimmed.to_string(), res);
    state.pending_conflicts.retain(|c| c.path != trimmed);
    let mut pins = load_resolution_pins(s);
    pins.insert(
        trimmed.to_string(),
        ResolutionPin {
            local_hash: conflict.local_hash,
            remote_hash: conflict.remote_hash,
        },
    );
    state.save(&s.dirs.sync_state_path())?;
    save_resolution_pins(s, &pins);
    s.emit(
        "sync.status_changed",
        json!({"what": "resolved", "path": trimmed}),
    );
    sync_status(s).await
}

async fn apply_remote_ahead_files(
    s: &Arc<Shared>,
    state: &mut SyncState,
    remote_ahead: &[String],
    remote_scoped: &BTreeMap<String, Vec<u8>>,
    secrets_to_apply: BTreeMap<String, String>,
) -> Result<Vec<String>, SyncError> {
    if remote_ahead.is_empty() && secrets_to_apply.is_empty() {
        return Ok(Vec::new());
    }
    let mut gw_files = BTreeMap::new();
    let mut local_updates = BTreeMap::new();
    let mut local_deletions = Vec::new();
    let mut delete_plugin_sources = false;
    for path in remote_ahead {
        if let Some(bytes) = remote_scoped.get(path) {
            if path.starts_with("gateway/") {
                gw_files.insert(path.clone(), String::from_utf8_lossy(bytes).into_owned());
            } else if path.starts_with("local/") {
                local_updates.insert(path.clone(), bytes.clone());
            }
        } else if path.starts_with("local/") {
            local_deletions.push(path.clone());
        } else if path == "gateway/plugin-sources.toml" {
            delete_plugin_sources = true;
        }
    }

    let mut applied_files = Vec::new();
    let mut pending_agents: BTreeSet<String> = state.pending_sync_agents.iter().cloned().collect();
    if !local_updates.is_empty() {
        let path_ctx = PathContext::current(&s.dirs, None);
        let (local_applied, pending) = import_local_files(s, &local_updates, &path_ctx)?;
        applied_files.extend(local_applied);
        pending_agents.extend(pending);
    }
    if !local_deletions.is_empty() {
        let (deleted_applied, pending) = delete_local_files(s, &local_deletions)?;
        applied_files.extend(deleted_applied);
        pending_agents.extend(pending);
    }
    if delete_plugin_sources {
        remove_if_exists(&s.dirs.plugin_sources_path())
            .map_err(|e| SyncError::Io(e.to_string()))?;
        applied_files.push("gateway/plugin-sources.toml".into());
    }
    state.pending_sync_agents = pending_agents.into_iter().collect();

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
        state.pending_install_plugins = imp.pending_install_plugins;
        if had_desired {
            state.pending_agent_active =
                extract_pending_agent_active(&gw_files, &state.pending_install_plugins);
        }
    }
    Ok(applied_files)
}

fn active_auto_fetch_cfg(s: &Shared) -> Option<SyncConfig> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).ok()?;
    (cfg.enabled && !cfg.remote_url.trim().is_empty() && cfg.auto_fetch_interval_mins > 0)
        .then_some(cfg)
}

pub(crate) async fn background_fetch_loop(s: Arc<Shared>) {
    let stop = super::shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    loop {
        let notified = s.sync_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let Some(cfg) = active_auto_fetch_cfg(&s) else {
            tokio::select! {
                () = &mut stop => return,
                () = &mut notified => continue,
            }
        };
        let wait_dur = std::time::Duration::from_secs(u64::from(cfg.auto_fetch_interval_mins) * 60);
        let due = tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(wait_dur) => true,
            () = &mut notified => false,
        };
        if !due {
            continue;
        }
        if let Some(latest) = active_auto_fetch_cfg(&s) {
            if latest.auto_sync {
                let _ = sync_auto_cycle(&s).await;
            } else {
                let _ = sync_fetch(&s).await;
            }
        }
    }
}
