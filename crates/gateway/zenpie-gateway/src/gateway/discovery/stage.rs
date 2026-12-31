use std::collections::BTreeSet;
use std::sync::Arc;

use crate::gateway::Json;
use axum::http::StatusCode;
use serde::Deserialize;
use zenpie_api::{CacheMode, PluginCatalogResponse, PluginSyncRequest, PluginSyncResponse};
use zenpie_host::TrustRecord;
use zenpie_host::discovery::{self, InstallState, Source, Sources, Staged, UpdateDiff};
use zenpie_x::json::{Value, json};

use super::{cleanup_staging_dirs, de, fresh_ttl_secs, read_manifest, remove_dir_all_resilient};
use crate::gateway::admin::AdminError;
use crate::gateway::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use crate::gateway::state::host_version;
use crate::gateway::{GatewayError, Shared, lock};

impl Shared {
    pub(crate) async fn preview_unified(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<zenpie_api::PluginUpdateDiff, GatewayError> {
        if self.is_local_plugin(id)
            && let Some(host) = &self.local_host
        {
            let val = host
                .preview_update_json(&self.dirs.cache, id, source)
                .await
                .map_err(de)?;
            return zenpie_x::json::from_value(val).map_err(de);
        }
        let diff = match self.preview_with_force(id, source, false).await {
            Ok(d) => d,
            Err(e) if e.to_string().contains("桌面端本地插件") => {
                let Some(host) = &self.local_host else {
                    return Err(e);
                };
                let val = host
                    .preview_update_json(&self.dirs.cache, id, source)
                    .await
                    .map_err(de)?;
                return zenpie_x::json::from_value(val).map_err(de);
            }
            Err(e) => return Err(e),
        };
        let val = zenpie_x::json::to_value(diff).map_err(de)?;
        zenpie_x::json::from_value(val).map_err(de)
    }

    pub(crate) async fn preview_repo_unified(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<zenpie_api::PluginUpdateDiff, GatewayError> {
        match self.preview_repo(repository, release_api_url).await {
            Ok(diff) => {
                let val = zenpie_x::json::to_value(diff).map_err(de)?;
                zenpie_x::json::from_value(val).map_err(de)
            }
            Err(e) if e.to_string().contains("桌面端本地插件") => {
                let Some(host) = &self.local_host else {
                    return Err(e);
                };
                let val = host
                    .preview_repo_json(&self.dirs.cache, repository, release_api_url)
                    .await
                    .map_err(de)?;
                zenpie_x::json::from_value(val).map_err(de)
            }
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn apply_staged_unified(
        self: &Arc<Self>,
        id: &str,
        confirmed_sha256: &str,
        enable: Option<bool>,
    ) -> Result<Value, GatewayError> {
        if lock(&self.staged).contains_key(id) {
            return self
                .apply_staged_with_options(id, confirmed_sha256, enable)
                .await;
        }
        if let Some(host) = &self.local_host {
            let outcome = host.apply_staged(id, confirmed_sha256).await.map_err(de)?;
            if outcome.applied && enable == Some(true) {
                let _ = host.set_enabled(id, true).await;
            }
            self.on_plugin_mutated(
                id,
                true,
                "plugin.updated",
                json!({"id": id, "version": outcome.version}),
            );
            return zenpie_x::json::to_value(outcome).map_err(de);
        }
        self.apply_staged_with_options(id, confirmed_sha256, enable)
            .await
    }

    pub(crate) fn discard_staged_unified(&self, id: &str) {
        self.discard_staged(id);
        if let Some(host) = &self.local_host {
            host.discard_staged(id);
        }
    }

    pub(crate) async fn check_updates_unified(
        &self,
        mode: CacheMode,
    ) -> Result<Vec<zenpie_api::PluginUpdateStatus>, GatewayError> {
        let mut list = self.check_updates_with_mode(mode).await?;
        if let Some(host) = &self.local_host
            && let Ok(val) = host.check_updates_from_cache_json(&self.dirs.cache)
            && let Ok(local) =
                zenpie_x::json::from_value::<Vec<zenpie_api::PluginUpdateStatus>>(val)
        {
            for item in local {
                if !list.iter().any(|existing| existing.id() == item.id()) {
                    list.push(item);
                }
            }
        }
        Ok(list)
    }

    pub(crate) async fn preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<UpdateDiff, GatewayError> {
        self.preview_with_force(id, source, false).await
    }

    pub(crate) async fn preview_with_force(
        &self,
        id: &str,
        source: Option<&str>,
        force: bool,
    ) -> Result<UpdateDiff, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let (dir, current) = match discovery::find_installed_plugin_dir(&self.dirs.plugins(), id) {
            Some((d, m)) => (d, Some(m)),
            None => (self.dirs.plugins().join(id), None),
        };
        let state = InstallState::load(&self.dirs.data, id);
        let sources = self.sources()?;
        let source_id = match &current {
            Some(manifest) => {
                discovery::resolve_installed_source_id(manifest, state.as_ref(), &sources)
                    .map_err(de)?
            }
            None => source.unwrap_or(discovery::OFFICIAL_SOURCE_ID).to_string(),
        };
        if source.is_some_and(|s| s != source_id) {
            return Err(GatewayError::Invalid("来源不一致".into()));
        }
        let src = sources
            .get(&source_id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("插件来源 {source_id}")))?;
        let http = self.http_client();
        let fetched = self
            .sync_coord
            .sync_source(
                &http,
                &src,
                &self.dirs.cache,
                zenpie_x::now_unix_secs(),
                fresh_ttl_secs(),
                force,
            )
            .await
            .map_err(de)?;
        let entry = fetched
            .index
            .get(id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("索引 {source_id} 中的插件 {id}")))?;
        let detail = discovery::fetch_plugin_detail(
            &http,
            &src,
            &entry,
            &self.dirs.cache,
            discovery::SWR_SYNC_TIMEOUT,
        )
        .await
        .map_err(de)?;
        let release = detail
            .best_compatible(host_version(), &self.host_policy)
            .ok_or_else(|| {
                GatewayError::Invalid(
                    discovery::compatibility(&entry, host_version(), &self.host_policy)
                        .err()
                        .unwrap_or_else(|| format!("{id} 没有与当前宿主兼容的发布版本")),
                )
            })?;
        if release
            .slots
            .iter()
            .any(|s| s.slot == "skills" || s.slot == "agent")
        {
            return Err(GatewayError::Invalid(format!(
                "{id} 属于桌面端本地插件，请在 ZenPie 桌面应用中安装与管理"
            )));
        }
        discovery::validate_download_url(&src.repository, &release.tag, &release.download_url)
            .map_err(de)?;
        let (archive, _) = discovery::download_cached(
            &http,
            &release.download_url,
            &release.sha256,
            &self.dirs.cache,
        )
        .await
        .map_err(de)?;
        let current_sha = current
            .as_ref()
            .and_then(|m| {
                state
                    .as_ref()
                    .map(|s| s.combined_sha256.clone())
                    .or_else(|| zenpie_host::digest_dir(&dir, m).ok())
            })
            .unwrap_or_default();
        let staged = discovery::stage_archive(
            &archive,
            &entry.id,
            release,
            &src,
            &self.dirs.plugins(),
            current.as_ref().map(|m| (m, current_sha.as_str())),
            &self.host_policy,
        )
        .map_err(de)?;
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let diff = staged.diff.clone();
        lock(&self.staged).insert(id.to_string(), staged);
        Ok(diff)
    }

    pub(crate) async fn preview_repo(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<UpdateDiff, GatewayError> {
        let repo = repository.trim().trim_end_matches('/');
        let https = repo.starts_with("https://");
        if !(https || (self.dev_network && repo.starts_with("http://"))) {
            return Err(GatewayError::Invalid(format!(
                "仓库地址 {repo} 必须是 https 地址"
            )));
        }
        if let Some(api_raw) = release_api_url {
            let api = zenpie_x::url::Url::parse(api_raw.trim())
                .map_err(|_| GatewayError::Invalid("release_api_url 格式不合法".into()))?;
            if !api.username().is_empty() || api.password().is_some() {
                return Err(GatewayError::Invalid(
                    "release_api_url 不允许包含凭据".into(),
                ));
            }
            if !self.dev_network {
                if api.scheme() != "https" {
                    return Err(GatewayError::Invalid(
                        "release_api_url 必须是 https 地址".into(),
                    ));
                }
                let host = api.host_str().unwrap_or_default().to_ascii_lowercase();
                if host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| !zenpie_core::net::public_destination(ip))
                {
                    return Err(GatewayError::Invalid(
                        "release_api_url 不能指向本机或内网地址".into(),
                    ));
                }
            }
        }
        let http = self.http_client();
        let (tag, download_url, expected_sha) =
            discovery::resolve_standalone_release(&http, repo, release_api_url)
                .await
                .map_err(de)?;
        let (archive, _) =
            discovery::download_cached(&http, &download_url, &expected_sha, &self.dirs.cache)
                .await
                .map_err(de)?;
        let staged = discovery::stage_standalone_archive(
            &archive,
            repo,
            &tag,
            &expected_sha,
            &self.dirs.plugins(),
            None,
            &self.host_policy,
        )
        .map_err(de)?;
        if let Err(err) = discovery::check_min_host_version(&staged.manifest, host_version()) {
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(GatewayError::Invalid(err.to_string()));
        }
        if staged
            .manifest
            .modules
            .iter()
            .any(|m| !m.slot.runs_in_gateway())
        {
            let id = staged.manifest.id.clone();
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(GatewayError::Invalid(format!(
                "{id} 属于桌面端本地插件，请在 ZenPie 桌面应用中安装与管理"
            )));
        }
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let id = staged.manifest.id.clone();
        let diff = staged.diff.clone();
        lock(&self.staged).insert(id, staged);
        Ok(diff)
    }

    pub(crate) async fn activate_exclusive(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<Value, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let target_slots: BTreeSet<zenpie_host::Slot> = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            let cand = rec
                .candidate
                .as_ref()
                .ok_or_else(|| GatewayError::Invalid(format!("插件 {id} 不可加载")))?;
            cand.manifest
                .modules
                .iter()
                .filter(|m| m.slot.cardinality() == zenpie_host::Cardinality::Exclusive)
                .map(|m| m.slot)
                .collect()
        };
        if target_slots.is_empty() {
            return Err(GatewayError::Invalid(format!(
                "插件 {id} 不声明任何独占槽位，请直接 enable"
            )));
        }
        let displaced: Vec<String> = {
            let plugins = lock(&self.plugins);
            plugins
                .iter()
                .filter(|(other_id, rec)| {
                    other_id.as_str() != id
                        && rec.candidate.as_ref().is_some_and(|c| {
                            c.manifest
                                .modules
                                .iter()
                                .any(|m| target_slots.contains(&m.slot))
                        })
                })
                .map(|(other_id, _)| other_id.clone())
                .collect()
        };
        {
            let mut edit = self.begin_config_edit("plugin.exclusive_switch");
            edit.config
                .active_plugins
                .retain(|p| p != id && !displaced.iter().any(|d| d == p));
            edit.config.active_plugins.push(id.to_string());
            edit.config.active_plugins.sort();
            edit.commit()?;
        }
        let _ = self.guard.release(id);
        let _ = self.guard.release(id);
        self.refresh_plugins().await?;
        self.on_plugin_mutated(
            id,
            true,
            "plugin.exclusive_switched",
            json!({"id": id, "displaced": displaced}),
        );
        Ok(json!({"ok": true, "active": id, "displaced": displaced}))
    }

    pub(crate) fn discard_staged(&self, id: &str) {
        let dir = lock(&self.staged).remove(id).map(|s| s.dir);
        Staged::discard(&self.dirs.plugins(), &self.dirs.state, id, dir.as_deref());
    }

    pub(crate) async fn remove_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let plugins_dir = self.dirs.plugins();
        let dir = plugins_dir.join(id);
        let rollback = plugins_dir.join(".rollback").join(id);
        let record_dir = lock(&self.plugins).get(id).map(|r| r.dir.clone());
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
            && m.modules.iter().any(|md| !md.slot.runs_in_gateway())
        {
            return Err(GatewayError::Invalid(format!(
                "{id} 属于桌面端本地插件，请在 ZenPie 桌面应用中安装与管理"
            )));
        }
        let known = dir.exists()
            || record_dir.as_ref().is_some_and(|d| d.exists())
            || rollback.exists()
            || InstallState::load(&self.dirs.data, id).is_some()
            || lock(&self.plugins).contains_key(id)
            || lock(&self.staged).contains_key(id);
        if !known {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        if self.loader.has_slot(id, zenpie_host::Slot::Observer) {
            self.pipeline
                .drain_observer(id, crate::gateway::pipeline::OBSERVER_DRAIN_BUDGET)
                .await;
        }
        let cfg_snapshot = self.config();
        let was_provider_or_routed = manifest.as_ref().is_some_and(|m| {
            m.modules
                .iter()
                .any(|md| md.slot == zenpie_host::Slot::Provider)
        }) || cfg_snapshot.router.routes.iter().any(|r| {
            r.candidates
                .iter()
                .any(|c| !c.is_peer() && c.plugin.as_deref() == Some(id))
        });
        let pipeline_changed = cfg_snapshot
            .pipeline
            .middlewares
            .iter()
            .any(|m| m.plugin_id == id)
            || cfg_snapshot
                .pipeline
                .observers
                .iter()
                .any(|o| o.plugin_id == id);
        let has_config_refs = cfg_snapshot.active_plugins.iter().any(|p| p == id)
            || pipeline_changed
            || cfg_snapshot.granted_hosts.contains_key(id)
            || cfg_snapshot.plugin_settings.contains_key(id);
        if has_config_refs {
            {
                let mut edit = self.begin_config_edit("plugin.removed");
                edit.config.active_plugins.retain(|p| p != id);
                edit.config
                    .pipeline
                    .middlewares
                    .retain(|m| m.plugin_id != id);
                edit.config.pipeline.observers.retain(|o| o.plugin_id != id);
                edit.config.granted_hosts.remove(id);
                edit.config.plugin_settings.remove(id);
                edit.commit()?;
            }
        }
        self.loader.deactivate(id).await;
        let staged = lock(&self.staged).remove(id);
        if let Some(staged) = staged
            && staged.dir.exists()
        {
            let _ = remove_dir_all_resilient(&staged.dir);
        }
        discovery::remove_staged_meta(&self.dirs.state, id);
        cleanup_staging_dirs(&plugins_dir, id);
        self.mutate_ledger(&mut |ledger| ledger.revoke(id).is_some())?;
        let _ = self.guard.release(id);
        remove_dir_all_resilient(&dir).map_err(de)?;
        if let Some(rec_dir) = record_dir
            && rec_dir != dir
            && rec_dir.parent() == Some(plugins_dir.as_path())
        {
            remove_dir_all_resilient(&rec_dir).map_err(de)?;
        }
        remove_dir_all_resilient(&rollback).map_err(de)?;
        InstallState::remove(&self.dirs.data, id).map_err(de)?;
        InstallState::clear_auto_update_suppression(&self.dirs.data, id);
        self.provider_models
            .set_plugin_anonymous_providers(id, BTreeSet::new());
        let _ = self.guard.release(id);
        self.refresh_plugins().await?;
        if was_provider_or_routed {
            let removed = std::collections::BTreeSet::from([id.to_string()]);
            self.reconcile_inactive_provider_plugins(&removed, &std::collections::BTreeSet::new());
        }
        if pipeline_changed {
            self.emit("pipeline.updated", json!({"removed": id}));
        }
        self.on_plugin_mutated(id, true, "plugin.removed", json!({"id": id}));
        Ok(())
    }

    pub(crate) async fn apply_staged_with_options(
        self: &Arc<Self>,
        id: &str,
        confirmed_sha256: &str,
        enable: Option<bool>,
    ) -> Result<Value, GatewayError> {
        let staged = lock(&self.staged)
            .get(id)
            .cloned()
            .ok_or_else(|| GatewayError::Invalid(format!("没有 {id} 的暂存预览，请先查看更新")))?;
        let old_trust: Option<TrustRecord> = lock(&self.ledger).get(id).cloned();
        let rollback_root = self.dirs.plugins().join(".rollback").join(id);
        let was_installed =
            discovery::find_installed_plugin_dir(&self.dirs.plugins(), id).is_some();
        discovery::apply(
            &self.dirs.plugins(),
            &self.dirs.data,
            &staged,
            confirmed_sha256,
        )
        .map_err(de)?;
        lock(&self.staged).remove(id);
        discovery::remove_staged_meta(&self.dirs.state, id);
        if let Some(t) = &old_trust
            && was_installed
        {
            let bytes = zenpie_x::json::to_vec(t).map_err(de)?;
            zenpie_x::atomic_write(&rollback_root.join("trust.json"), &bytes).map_err(de)?;
        }
        let candidate = zenpie_host::Candidate {
            manifest: staged.manifest.clone(),
            sha256: staged.state.combined_sha256.clone(),
            source: staged.state.source_label(),
        };
        self.mutate_ledger(&mut |ledger| {
            ledger.confirm(&candidate);
            true
        })?;
        let should_enable = !was_installed
            && match enable {
                Some(true) => true,
                Some(false) => false,
                None => staged.manifest.modules.iter().any(|m| {
                    matches!(
                        m.slot,
                        zenpie_host::Slot::Router
                            | zenpie_host::Slot::Protocol
                            | zenpie_host::Slot::Mcp
                    ) && self.bus.active(m.slot).is_none()
                }),
            };
        if should_enable {
            {
                let mut edit = self.begin_config_edit("plugin.auto_enable");
                if !edit.config.active_plugins.iter().any(|p| p == id) {
                    edit.config.active_plugins.push(id.to_string());
                }
                edit.commit()?;
            }
        }
        let _ = self.guard.release(id);
        let _ = self.guard.release(id);
        self.refresh_plugins().await?;
        let state = lock(&self.plugins).get(id).map(|r| r.state.clone());
        let failure_reason = match &state {
            Some(zenpie_api::PluginState::Failed { reason }) => Some(reason.as_str()),
            Some(zenpie_api::PluginState::Quarantined) => Some("插件启动崩溃并被隔离"),
            _ => None,
        };
        if let Some(reason) = failure_reason
            && was_installed
        {
            tracing::warn!(plugin = %id, "新版启动失败，自动回滚：{reason}");
            let rolled = self.rollback_plugin(id).await?;
            return Ok(json!({"applied": false, "rolled_back": rolled, "reason": reason}));
        }
        InstallState::clear_auto_update_suppression(&self.dirs.data, id);
        self.on_plugin_mutated(
            id,
            true,
            "plugin.updated",
            json!({"id": id, "version": staged.manifest.version}),
        );
        Ok(json!({"applied": true, "id": id, "version": staged.manifest.version, "state": state}))
    }

    pub(crate) async fn rollback_plugin(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<String, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let root = self.dirs.plugins().join(".rollback").join(id);
        let trust: Option<TrustRecord> = std::fs::read(root.join("trust.json"))
            .ok()
            .and_then(|b| zenpie_x::json::from_slice(&b).ok());
        let (version, _) =
            discovery::rollback(&self.dirs.plugins(), &self.dirs.data, id).map_err(de)?;
        self.mutate_ledger(&mut |ledger| {
            match &trust {
                Some(t) => ledger.restore(t.clone()),
                None => {
                    ledger.revoke(id);
                }
            }
            true
        })?;
        let _ = self.guard.release(id);
        self.refresh_plugins().await?;
        InstallState::clear_auto_update_suppression(&self.dirs.data, id);
        self.on_plugin_mutated(
            id,
            true,
            "plugin.rolled_back",
            json!({"id": id, "version": version}),
        );
        Ok(version)
    }

    pub(crate) fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let mut st = match InstallState::load(&self.dirs.data, id) {
            Some(st) => st,
            None => {
                let (dir, manifest) =
                    discovery::find_installed_plugin_dir(&self.dirs.plugins(), id)
                        .ok_or_else(|| GatewayError::NotFound(format!("插件 {id} 的安装记录")))?;
                let sources = self.sources()?;
                let source_id = discovery::resolve_installed_source_id(&manifest, None, &sources)
                    .map_err(de)?;
                let src = sources
                    .get(&source_id)
                    .ok_or_else(|| GatewayError::NotFound(format!("插件来源 {source_id}")))?;
                let combined_sha256 = zenpie_host::digest_dir(&dir, &manifest).unwrap_or_default();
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
        st.save(&self.dirs.data, id).map_err(de)?;
        if let Some(rec) = lock(&self.plugins).get_mut(id) {
            rec.pinned = pinned;
        }
        self.on_plugin_mutated(
            id,
            false,
            "plugin.state_changed",
            json!([{"id": id, "pinned": pinned}]),
        );
        Ok(())
    }

    pub(crate) fn warm_cached_catalog_icons(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>, GatewayError> {
        let cat = self.catalog_local(None, false)?;
        let cached = super::icons::load_cached_catalog_icons(&self.dirs.cache, &cat.plugins);
        *lock(&self.catalog_icons_cache) = cached.clone();
        Ok(cached)
    }

    pub(crate) async fn sync_catalog_icons_now(&self) {
        let Ok(cat) = self.catalog_local(None, false) else {
            return;
        };
        let cache_empty = lock(&self.catalog_icons_cache).is_empty();
        if cache_empty && !cat.plugins.is_empty() {
            let cached = super::icons::load_cached_catalog_icons(&self.dirs.cache, &cat.plugins);
            if !cached.is_empty() {
                *lock(&self.catalog_icons_cache) = cached;
            }
        }
        let Ok(sources) = self.sources() else { return };
        let client = (*self.http_client()).clone();
        if let Some(updated) = super::icons::sync_missing_catalog_icons(
            &self.dirs.cache,
            client,
            &cat.plugins,
            &sources.sources,
        )
        .await
        {
            *lock(&self.catalog_icons_cache) = updated.clone();
            self.emit(
                "plugin.catalog_icons_updated",
                json!({"count": updated.len()}),
            );
        }
    }

    pub(crate) fn spawn_catalog_icons_sync(self: &Arc<Self>) {
        let s = Arc::clone(self);
        tokio::spawn(async move {
            s.sync_catalog_icons_now().await;
        });
    }
}

type R<T> = Result<Json<T>, AdminError>;

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["plugins", "sources"] => match method {
            "GET" => DispatchMatch::Handled(list_sources_route(req).await),
            "POST" => DispatchMatch::Handled(add_source_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "sources", id] => match method {
            "DELETE" => DispatchMatch::Handled(remove_source_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "catalog"] => match method {
            "GET" => DispatchMatch::Handled(catalog_route_handler(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "catalog", "icons"] => match method {
            "GET" => DispatchMatch::Handled(catalog_icons_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "updates"] => match method {
            "GET" => DispatchMatch::Handled(updates_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "sync"] => match method {
            "POST" => DispatchMatch::Handled(sync_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "install"] => match method {
            "POST" => DispatchMatch::Handled(install_preview_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", "update-safe"] | ["plugins", "install-recommended"] => {
            super::recommended::dispatch_admin(method, segs, req).await
        }
        ["plugins", id, "update", "preview"] => match method {
            "POST" => DispatchMatch::Handled(update_preview_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "update", "apply"] => match method {
            "POST" => DispatchMatch::Handled(update_apply_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "rollback"] => match method {
            "POST" => DispatchMatch::Handled(rollback_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "pin"] => match method {
            "POST" => DispatchMatch::Handled(pin_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "unpin"] => match method {
            "POST" => DispatchMatch::Handled(unpin_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "activate-exclusive"] => match method {
            "POST" => DispatchMatch::Handled(activate_exclusive_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id] => match method {
            "DELETE" => DispatchMatch::Handled(remove_route(id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn list_sources_route(req: &RpcRequest) -> RpcResult {
    finish_admin(list_sources(req.shared()).await)
}

async fn add_source_route(req: &RpcRequest) -> RpcResult {
    let body: AddSourceReq = req.json()?;
    finish_admin(add_source(req.shared(), body).await)
}

async fn remove_source_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(remove_source(req.shared(), id.to_string()).await)
}

async fn catalog_route_handler(req: &RpcRequest) -> RpcResult {
    let query: CatalogQuery = req.query()?;
    finish_admin(catalog_route(req.shared(), query).await)
}

async fn updates_route(req: &RpcRequest) -> RpcResult {
    finish_admin(updates_route_impl(req.shared()).await)
}

async fn sync_route(req: &RpcRequest) -> RpcResult {
    let body: Option<PluginSyncRequest> = req.opt_json()?;
    finish_admin(sync_route_impl(req.shared(), body).await)
}

async fn install_preview_route(req: &RpcRequest) -> RpcResult {
    let body: InstallReq = req.json()?;
    finish_admin(install_preview(req.shared(), body).await)
}

async fn update_preview_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(update_preview(req.shared(), id.to_string()).await)
}

async fn update_apply_route(id: &str, req: &RpcRequest) -> RpcResult {
    let body: ApplyReq = req.json()?;
    finish_admin(update_apply(req.shared(), id.to_string(), body).await)
}

async fn rollback_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(rollback_route_impl(req.shared(), id.to_string()).await)
}

async fn pin_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(pin_route_impl(req.shared(), id.to_string()).await)
}

async fn unpin_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(unpin_route_impl(req.shared(), id.to_string()).await)
}

async fn remove_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(remove_route_impl(req.shared(), id.to_string()).await)
}

async fn activate_exclusive_route(id: &str, req: &RpcRequest) -> RpcResult {
    finish_admin(activate_exclusive_route_impl(req.shared(), id.to_string()).await)
}

async fn catalog_icons_route(req: &RpcRequest) -> RpcResult {
    finish_admin(catalog_icons_route_impl(req.shared()).await)
}

async fn list_sources(s: Arc<Shared>) -> R<Sources> {
    Ok(Json(s.sources()?))
}

#[derive(Deserialize)]
struct AddSourceReq {
    id: String,
    repository: String,
    #[serde(default)]
    index_url: Option<String>,
}

async fn add_source(s: Arc<Shared>, r: AddSourceReq) -> R<Source> {
    Ok(Json(s.add_source(
        &r.id,
        &r.repository,
        r.index_url.as_deref(),
    )?))
}

async fn remove_source(s: Arc<Shared>, id: String) -> R<Value> {
    s.remove_source(&id)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
struct CatalogQuery {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    mark_seen: bool,
}

async fn catalog_route(s: Arc<Shared>, q: CatalogQuery) -> R<PluginCatalogResponse> {
    Ok(Json(s.catalog_local(q.source.as_deref(), q.mark_seen)?))
}

async fn updates_route_impl(s: Arc<Shared>) -> R<Vec<zenpie_api::PluginUpdateStatus>> {
    let mut list = s.updates_local()?;
    if let Some(host) = &s.local_host
        && let Ok(val) = host.check_updates_from_cache_json(&s.dirs.cache)
        && let Ok(local) = zenpie_x::json::from_value::<Vec<zenpie_api::PluginUpdateStatus>>(val)
    {
        for item in local {
            if !list.iter().any(|existing| existing.id() == item.id()) {
                list.push(item);
            }
        }
    }
    Ok(Json(list))
}

async fn sync_route_impl(s: Arc<Shared>, body: Option<PluginSyncRequest>) -> R<PluginSyncResponse> {
    let req = body.unwrap_or_default();
    Ok(Json(s.sync_indexes(&req).await?))
}

#[derive(Deserialize)]
struct InstallReq {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    release_api_url: Option<String>,
}

async fn install_preview(s: Arc<Shared>, r: InstallReq) -> R<zenpie_api::PluginUpdateDiff> {
    if let Some(repo) = r.repository.as_deref().filter(|s| !s.trim().is_empty()) {
        return Ok(Json(
            s.preview_repo_unified(repo, r.release_api_url.as_deref())
                .await?,
        ));
    }
    let id = r.id.ok_or_else(|| {
        AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "需要提供插件 id 或单插件仓库 repository",
        )
    })?;
    Ok(Json(s.preview_unified(&id, r.source.as_deref()).await?))
}

async fn update_preview(s: Arc<Shared>, id: String) -> R<zenpie_api::PluginUpdateDiff> {
    Ok(Json(s.preview_unified(&id, None).await?))
}

#[derive(Deserialize)]
struct ApplyReq {
    expected_combined_sha256: String,
    #[serde(default)]
    enable: Option<bool>,
}

async fn update_apply(s: Arc<Shared>, id: String, r: ApplyReq) -> R<Value> {
    Ok(Json(
        s.apply_staged_unified(&id, &r.expected_combined_sha256, r.enable)
            .await?,
    ))
}

async fn rollback_route_impl(s: Arc<Shared>, id: String) -> R<Value> {
    let v = if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        let ver = host.rollback_plugin(&id).await.map_err(de)?;
        s.on_plugin_mutated(
            &id,
            true,
            "plugin.rolled_back",
            json!({"id": id, "version": ver}),
        );
        ver
    } else {
        s.rollback_plugin(&id).await?
    };
    Ok(Json(json!({"version": v})))
}

async fn pin_route_impl(s: Arc<Shared>, id: String) -> R<Value> {
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        host.set_pinned(&id, true).map_err(de)?;
        s.on_plugin_mutated(
            &id,
            false,
            "plugin.state_changed",
            json!([{"id": id, "pinned": true}]),
        );
    } else {
        s.set_pinned(&id, true)?;
    }
    Ok(Json(json!({"ok": true})))
}

async fn unpin_route_impl(s: Arc<Shared>, id: String) -> R<Value> {
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        host.set_pinned(&id, false).map_err(de)?;
        s.on_plugin_mutated(
            &id,
            false,
            "plugin.state_changed",
            json!([{"id": id, "pinned": false}]),
        );
    } else {
        s.set_pinned(&id, false)?;
    }
    Ok(Json(json!({"ok": true})))
}

async fn remove_route_impl(s: Arc<Shared>, id: String) -> R<Value> {
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        host.remove_plugin(&id).await.map_err(de)?;
        s.on_plugin_mutated(&id, true, "plugin.removed", json!({"id": id}));
    } else {
        s.remove_plugin(&id).await?;
    }
    Ok(Json(json!({"ok": true})))
}

async fn activate_exclusive_route_impl(s: Arc<Shared>, id: String) -> R<Value> {
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        host.switch_exclusive("skills", &id).await.map_err(de)?;
        s.on_plugin_mutated(
            &id,
            true,
            "plugin.exclusive_switched",
            json!({"id": id, "slot": "skills"}),
        );
        return Ok(Json(json!({"ok": true, "active": id})));
    }
    Ok(Json(s.activate_exclusive(&id).await?))
}

async fn catalog_icons_route_impl(s: Arc<Shared>) -> R<zenpie_api::CatalogIconsResponse> {
    let cached = s.warm_cached_catalog_icons()?;
    s.spawn_catalog_icons_sync();
    Ok(Json(zenpie_api::CatalogIconsResponse { icons: cached }))
}
