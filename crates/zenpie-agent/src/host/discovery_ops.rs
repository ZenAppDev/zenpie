use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use zenpie_host::discovery::{
    self, DEFAULT_FRESH_TTL_SECS, IndexSyncCoordinator, InstallState, Sources, Staged,
    cleanup_staging_dirs, read_manifest,
};
use zenpie_host::{Candidate, Manifest, TrustRecord, digest_dir};
use zenpie_x::remove_dir_all_resilient;

use super::{
    ACTIVE_FILE, HostError, LEDGER_FILE, LocalApplyOutcome, LocalHost, LocalState, host_version,
    io, lock,
};

fn local_sync_coord() -> &'static IndexSyncCoordinator {
    static COORD: OnceLock<IndexSyncCoordinator> = OnceLock::new();
    COORD.get_or_init(IndexSyncCoordinator::default)
}

impl LocalHost {
    pub fn check_updates_from_cache_json(&self, cache_dir: &Path) -> Result<Value, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let now = zenpie_x::now_unix_secs();
        let mut indexes = BTreeMap::new();
        let mut enabled_sources = BTreeSet::new();
        for src in sources.sources.into_iter().filter(|s| s.enabled) {
            enabled_sources.insert(src.id.clone());
            if let Some(cached) =
                discovery::read_cached_index(&src, cache_dir, now, DEFAULT_FRESH_TTL_SECS)
            {
                indexes.insert(src.id.clone(), cached.index);
            }
        }
        let mut out = Vec::new();
        let manifests: Vec<Manifest> = lock(&self.records)
            .values()
            .filter_map(|r| {
                r.candidate
                    .as_ref()
                    .map(|c| c.manifest.clone())
                    .or_else(|| r.rejected_manifest.clone())
            })
            .collect();
        for m in manifests {
            let state = InstallState::load(&self.data_dir, &m.id);
            out.push(discovery::check_update_with_enabled_sources(
                &m,
                state.as_ref(),
                &indexes,
                &enabled_sources,
                host_version(),
                &self.host_policy,
            ));
        }
        zenpie_x::json::to_value(out).map_err(io)
    }

    pub fn plugin_update_diagnostics_json(&self, cache_dir: &Path, ids: &[String]) -> Value {
        let Ok(sources) = Sources::load(&self.dirs.plugin_sources_path()) else {
            return Value::Object(serde_json::Map::new());
        };
        let now = zenpie_x::now_unix_secs();
        let mut indexes = BTreeMap::new();
        for src in sources.sources.iter().filter(|s| s.enabled) {
            if let Some(cached) =
                discovery::read_cached_index(src, cache_dir, now, DEFAULT_FRESH_TTL_SECS)
            {
                indexes.insert(src.id.clone(), cached.index);
            }
        }
        let installed = discovery::find_installed_plugins(&self.plugins_dir());
        let mut out = serde_json::Map::new();
        for id in ids {
            let switchable_source_id = installed.get(id).and_then(|(_, manifest)| {
                let state = InstallState::load(&self.data_dir, id);
                discovery::matching_registry_source_for_local(
                    manifest,
                    state.as_ref(),
                    &sources,
                    &indexes,
                )
                .map(|s| s.id.clone())
            });
            let replacement = discovery::find_replacement_entry(id, &indexes);
            if switchable_source_id.is_none() && replacement.is_none() {
                continue;
            }
            let (replacement_id, replacement_name, replacement_source_id, replacement_is_local) =
                match replacement {
                    Some((src_id, entry)) => (
                        Some(entry.id.clone()),
                        Some(entry.name.clone()),
                        Some(src_id.to_string()),
                        entry
                            .slots
                            .iter()
                            .any(|s| s.slot == "skills" || s.slot == "agent"),
                    ),
                    None => (None, None, None, false),
                };
            out.insert(
                id.clone(),
                json!({
                    "switchable_source_id": switchable_source_id,
                    "replacement_id": replacement_id,
                    "replacement_name": replacement_name,
                    "replacement_source_id": replacement_source_id,
                    "replacement_is_local": replacement_is_local,
                }),
            );
        }
        Value::Object(out)
    }

    pub fn local_plugins_rev(&self) -> u64 {
        InstallState::read_local_rev(&self.plugins_dir())
    }

    pub fn bump_local_plugins_rev(&self) -> u64 {
        InstallState::bump_local_rev(&self.plugins_dir())
    }

    pub fn is_official_installed(data_dir: &Path, id: &str, fallback_source: &str) -> bool {
        InstallState::is_official_installed(data_dir, id, fallback_source)
    }

    pub fn is_auto_update_suppressed(
        data_dir: &Path,
        id: &str,
        latest_version: &str,
        now: u64,
    ) -> bool {
        InstallState::is_auto_update_suppressed(data_dir, id, latest_version, now)
    }

    pub fn record_auto_update_manual_review(data_dir: &Path, id: &str, version: &str) {
        InstallState::record_auto_update_manual_review(data_dir, id, version);
    }

    pub fn record_auto_update_failure(data_dir: &Path, id: &str, version: &str, now: u64) {
        InstallState::record_auto_update_failure(data_dir, id, version, now);
    }

    pub fn clear_auto_update_suppression(data_dir: &Path, id: &str) {
        InstallState::clear_auto_update_suppression(data_dir, id);
    }

    pub fn cleanup_stale_staging_dirs(&self) -> usize {
        Staged::cleanup_stale_staging_dirs(&self.plugins_dir(), Duration::from_secs(3600))
    }

    pub fn discard_staged(&self, id: &str) {
        let dir = lock(&self.staged).remove(id).map(|s| s.dir);
        Staged::discard(&self.plugins_dir(), &self.dirs.state, id, dir.as_deref());
    }

    pub fn rebind_plugin_to_registry_source(&self, id: &str) -> Result<String, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let st = discovery::rebind_installed_to_registry(
            &self.plugins_dir(),
            &self.data_dir,
            id,
            &sources,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        InstallState::clear_auto_update_suppression(&self.data_dir, id);
        self.bump_local_plugins_rev();
        Ok(st
            .source_id
            .unwrap_or_else(|| discovery::OFFICIAL_SOURCE_ID.to_string()))
    }

    pub async fn preview_update_json(
        &self,
        cache_dir: &Path,
        id: &str,
        source: Option<&str>,
    ) -> Result<Value, HostError> {
        self.preview_update_json_with_force(cache_dir, id, source, false)
            .await
    }

    pub async fn preview_update_json_with_force(
        &self,
        cache_dir: &Path,
        id: &str,
        source: Option<&str>,
        force: bool,
    ) -> Result<Value, HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (dir, current) = match discovery::find_installed_plugin_dir(&self.plugins_dir(), id) {
            Some((d, m)) => (d, Some(m)),
            None => (self.plugins_dir().join(id), None),
        };
        let state = InstallState::load(&self.data_dir, id);
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let source_id = match &current {
            Some(manifest) => {
                discovery::resolve_installed_source_id(manifest, state.as_ref(), &sources)
                    .map_err(|e| HostError::InvalidPlan(e.to_string()))?
            }
            None => source.unwrap_or(discovery::OFFICIAL_SOURCE_ID).to_string(),
        };
        if source.is_some_and(|s| s != source_id) {
            return Err(HostError::InvalidPlan("来源不一致".into()));
        }
        let src = sources
            .get(&source_id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("订阅源 {source_id}")))?;
        let http = self.http_client();
        let fetched = local_sync_coord()
            .sync_source(
                &http,
                &src,
                cache_dir,
                zenpie_x::now_unix_secs(),
                DEFAULT_FRESH_TTL_SECS,
                force,
            )
            .await
            .map_err(io)?;
        let entry = fetched
            .index
            .get(id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("索引 {source_id} 中的插件 {id}")))?;
        discovery::compatibility(&entry, host_version(), &self.host_policy)
            .map_err(HostError::InvalidPlan)?;
        if !entry
            .slots
            .iter()
            .any(|s| s.slot == "skills" || s.slot == "agent")
        {
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由 zenpie 网关安装与管理"
            )));
        }
        discovery::validate_download_url(&src.repository, &entry.tag, &entry.download_url)
            .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (archive, _) =
            discovery::download_cached(&http, &entry.download_url, &entry.sha256, cache_dir)
                .await
                .map_err(io)?;
        let current_sha = current
            .as_ref()
            .and_then(|m| {
                state
                    .as_ref()
                    .map(|s| s.combined_sha256.clone())
                    .or_else(|| digest_dir(&dir, m).ok())
            })
            .unwrap_or_default();
        let staged = discovery::stage_archive(
            &archive,
            &entry,
            &src,
            &self.plugins_dir(),
            current.as_ref().map(|m| (m, current_sha.as_str())),
            &self.host_policy,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let diff_json = zenpie_x::json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id.to_string(), staged);
        Ok(diff_json)
    }

    pub async fn preview_repo_json(
        &self,
        cache_dir: &Path,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<Value, HostError> {
        let repo = repository.trim().trim_end_matches('/');
        let allow_http = self.http_policy.allow_plain_http || release_api_url.is_some();
        if !(repo.starts_with("https://") || (allow_http && repo.starts_with("http://"))) {
            return Err(HostError::InvalidPlan(format!(
                "仓库地址 {repo} 必须是 https 地址"
            )));
        }
        let http = self.http_client();
        let (tag, download_url, expected_sha) =
            discovery::resolve_standalone_release(&http, repo, release_api_url)
                .await
                .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (archive, _) =
            discovery::download_cached(&http, &download_url, &expected_sha, cache_dir)
                .await
                .map_err(io)?;
        let staged = discovery::stage_standalone_archive(
            &archive,
            repo,
            &tag,
            &expected_sha,
            &self.plugins_dir(),
            None,
            &self.host_policy,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        if let Err(err) = discovery::check_min_host_version(&staged.manifest, host_version()) {
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(HostError::InvalidPlan(err.to_string()));
        }
        if staged
            .manifest
            .modules
            .iter()
            .any(|m| m.slot.runs_in_gateway())
        {
            let id = staged.manifest.id.clone();
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由网关安装与管理"
            )));
        }
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let id = staged.manifest.id.clone();
        let diff_json = zenpie_x::json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id, staged);
        Ok(diff_json)
    }

    pub async fn apply_staged(
        &self,
        id: &str,
        confirmed_sha256: &str,
    ) -> Result<LocalApplyOutcome, HostError> {
        self.apply_staged_inner(id, confirmed_sha256, true).await
    }

    pub async fn apply_staged_in_batch(
        &self,
        id: &str,
        confirmed_sha256: &str,
    ) -> Result<LocalApplyOutcome, HostError> {
        self.apply_staged_inner(id, confirmed_sha256, false).await
    }

    async fn apply_staged_inner(
        &self,
        id: &str,
        confirmed_sha256: &str,
        bump_rev: bool,
    ) -> Result<LocalApplyOutcome, HostError> {
        let staged = lock(&self.staged)
            .remove(id)
            .ok_or_else(|| HostError::InvalidPlan(format!("没有 {id} 的暂存预览，请先查看更新")))?;
        discovery::remove_staged_meta(&self.dirs.state, id);
        let old_trust: Option<TrustRecord> = lock(&self.ledger).get(id).cloned();
        let rollback_root = self.plugins_dir().join(".rollback").join(id);
        let was_installed = discovery::find_installed_plugin_dir(&self.plugins_dir(), id).is_some();

        discovery::apply(
            &self.plugins_dir(),
            &self.data_dir,
            &staged,
            confirmed_sha256,
        )
        .map_err(|e| match e {
            discovery::DiscoveryError::ConfirmMismatch { .. } => HostError::ConfirmMismatch,
            other => io(other),
        })?;

        if let Some(t) = &old_trust
            && was_installed
        {
            let bytes = zenpie_x::json::to_vec(t).map_err(io)?;
            zenpie_x::atomic_write(&rollback_root.join("trust.json"), &bytes).map_err(io)?;
        }

        let ledger_text = {
            let candidate = Candidate {
                manifest: staged.manifest.clone(),
                sha256: staged.state.combined_sha256.clone(),
                source: staged.state.source_label(),
            };
            let mut ledger = lock(&self.ledger);
            ledger.confirm(&candidate);
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), ledger_text.as_bytes())
            .map_err(io)?;

        self.refresh().await?;
        let state = lock(&self.records).get(id).map(|r| r.state.clone());
        if let Some(LocalState::Failed { reason }) = state
            && was_installed
        {
            let rolled = self.rollback_plugin(id).await?;
            return Ok(LocalApplyOutcome {
                applied: false,
                id: id.to_string(),
                version: staged.manifest.version,
                rolled_back: Some(rolled),
                reason: Some(reason),
            });
        }
        InstallState::clear_auto_update_suppression(&self.data_dir, id);
        if bump_rev {
            self.bump_local_plugins_rev();
        }
        Ok(LocalApplyOutcome {
            applied: true,
            id: id.to_string(),
            version: staged.manifest.version,
            rolled_back: None,
            reason: None,
        })
    }

    pub async fn rollback_plugin(&self, id: &str) -> Result<String, HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let root = self.plugins_dir().join(".rollback").join(id);
        let trust: Option<TrustRecord> = std::fs::read(root.join("trust.json"))
            .ok()
            .and_then(|b| zenpie_x::json::from_slice(&b).ok());
        let (version, _) =
            discovery::rollback(&self.plugins_dir(), &self.data_dir, id).map_err(io)?;
        let ledger_text = {
            let mut ledger = lock(&self.ledger);
            match trust {
                Some(t) => ledger.restore(t),
                None => {
                    ledger.revoke(id);
                }
            }
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), ledger_text.as_bytes())
            .map_err(io)?;
        self.refresh().await?;
        InstallState::clear_auto_update_suppression(&self.data_dir, id);
        self.bump_local_plugins_rev();
        Ok(version)
    }

    pub async fn remove_plugin(&self, id: &str) -> Result<(), HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let plugins_dir = self.plugins_dir();
        let dir = plugins_dir.join(id);
        let rollback = plugins_dir.join(".rollback").join(id);
        let record_dir = lock(&self.records).get(id).map(|r| r.dir.clone());
        let manifest = read_manifest(&dir)
            .or_else(|| record_dir.as_deref().and_then(read_manifest))
            .or_else(|| {
                std::fs::read_dir(&rollback)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .find_map(|e| {
                        e.path()
                            .is_dir()
                            .then(|| read_manifest(&e.path()))
                            .flatten()
                    })
            })
            .or_else(|| lock(&self.staged).get(id).map(|s| s.manifest.clone()));
        if let Some(m) = &manifest
            && !m.modules.iter().any(|md| !md.slot.runs_in_gateway())
        {
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由 zenpie 网关卸载与管理"
            )));
        }
        let known = dir.exists()
            || record_dir.as_ref().is_some_and(|d| d.exists())
            || rollback.exists()
            || InstallState::load(&self.data_dir, id).is_some()
            || lock(&self.records).contains_key(id)
            || lock(&self.staged).contains_key(id);
        if !known {
            return Err(HostError::NotFound(id.to_string()));
        }

        let active_bytes = {
            let mut active = lock(&self.active);
            if active.remove(id) {
                Some(zenpie_x::json::to_vec_pretty(&*active).map_err(io)?)
            } else {
                None
            }
        };
        if let Some(bytes) = active_bytes {
            zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes)
                .map_err(io)?;
        }

        self.loader.deactivate(id).await;
        if let Some(staged) = lock(&self.staged).remove(id)
            && staged.dir.exists()
        {
            let _ = remove_dir_all_resilient(&staged.dir);
        }
        discovery::remove_staged_meta(&self.dirs.state, id);
        cleanup_staging_dirs(&plugins_dir, id);

        let ledger_text = {
            let mut ledger = lock(&self.ledger);
            if ledger.revoke(id).is_some() {
                Some(ledger.to_toml().map_err(io)?)
            } else {
                None
            }
        };
        if let Some(text) = ledger_text {
            zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), text.as_bytes())
                .map_err(io)?;
        }

        remove_dir_all_resilient(&dir).map_err(io)?;
        if let Some(rec_dir) = record_dir
            && rec_dir != dir
            && rec_dir.parent() == Some(plugins_dir.as_path())
        {
            remove_dir_all_resilient(&rec_dir).map_err(io)?;
        }
        remove_dir_all_resilient(&rollback).map_err(io)?;
        InstallState::remove(&self.data_dir, id).map_err(io)?;
        if let Ok(home) = self.executor.probe_home_dir() {
            let mut fallback_ids: Vec<String> = Vec::new();
            if let Some(m) = &manifest {
                for md in &m.modules {
                    if !md.slot.runs_in_gateway() && !md.name.trim().is_empty() {
                        fallback_ids.push(md.name.clone());
                    }
                }
            }
            if let Some(stripped) = id.strip_prefix("agent-")
                && !stripped.is_empty()
            {
                fallback_ids.push(stripped.to_string());
            }
            let _ = crate::sync::shell_wrapper::cleanup_plugin_launchers_on_uninstall(
                &self.dirs.agent_launchers_path(),
                &home,
                id,
                &fallback_ids,
            );
        }
        self.refresh().await?;
        InstallState::clear_auto_update_suppression(&self.data_dir, id);
        self.bump_local_plugins_rev();
        Ok(())
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let mut st = match InstallState::load(&self.data_dir, id) {
            Some(st) => st,
            None => {
                let (dir, manifest) = discovery::find_installed_plugin_dir(&self.plugins_dir(), id)
                    .ok_or_else(|| HostError::NotFound(format!("插件 {id} 的安装记录")))?;
                let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
                let source_id = discovery::resolve_installed_source_id(&manifest, None, &sources)
                    .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
                let src = sources
                    .get(&source_id)
                    .ok_or_else(|| HostError::NotFound(format!("订阅源 {source_id}")))?;
                let combined_sha256 = digest_dir(&dir, &manifest).unwrap_or_default();
                InstallState {
                    source_id: Some(src.id.clone()),
                    repository: src.repository.clone(),
                    installed_version: manifest.version,
                    installed_tag: None,
                    package_sha256: None,
                    combined_sha256,
                    pinned,
                    origin_kind: "registry".into(),
                }
            }
        };
        st.pinned = pinned;
        st.save(&self.data_dir, id).map_err(io)?;
        if let Some(rec) = lock(&self.records).get_mut(id) {
            rec.pinned = pinned;
        }
        self.bump_local_plugins_rev();
        Ok(())
    }
}
