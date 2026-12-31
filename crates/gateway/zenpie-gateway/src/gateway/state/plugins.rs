use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use zenpie_api::{PluginInfo, PluginState, PluginUi, SlotInfo};
use zenpie_host::discovery::{InstallState, has_rollback_snapshot};
use zenpie_host::{
    Candidate, GateOutcome, NavSlot, PluginKind, ScanIndex, Slot, digest_dir, digest_dir_cached,
    gate, read_plugin_icon_svg, scan_root,
};
use zenpie_x::json::{Value, json};

use super::{PluginRecord, Shared, host_version, lock};
use crate::gateway::{GatewayError, pipeline};

impl Shared {
    pub(crate) async fn refresh_plugins(self: &Arc<Self>) -> Result<(), GatewayError> {
        let _serial = self.refresh_lock.lock().await;
        let prev_active_providers = crate::gateway::provider_models::active_provider_plugins(self);
        let scan = scan_root(&self.dirs.plugins(), &self.host_policy);
        let scan_index_path = self.dirs.scan_index_path();
        let mut scan_index = ScanIndex::load(&scan_index_path);
        let mut scan_index_dirty = false;
        let mut seen_ids = BTreeSet::new();
        let mut records: BTreeMap<String, PluginRecord> = BTreeMap::new();
        let mut candidates = Vec::new();
        for dir in &scan.plugins {
            seen_ids.insert(dir.manifest.id.clone());
            let local_only = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if local_only {
                continue;
            }
            let install_state = InstallState::load(&self.dirs.data, &dir.manifest.id);
            let pinned = install_state.as_ref().is_some_and(|st| st.pinned);
            let can_rollback = has_rollback_snapshot(&self.dirs.plugins(), &dir.manifest.id);
            let icon_svg = read_plugin_icon_svg(&dir.path, &dir.manifest);
            match digest_dir_cached(&dir.path, &dir.manifest, &mut scan_index, false) {
                Ok((sha256, hit)) => {
                    if !hit {
                        scan_index_dirty = true;
                    }
                    let source = install_state
                        .as_ref()
                        .map(InstallState::source_label)
                        .or_else(|| {
                            lock(&self.ledger)
                                .get(&dir.manifest.id)
                                .filter(|trusted| trusted.sha256 == sha256)
                                .map(|trusted| trusted.source.clone())
                        })
                        .unwrap_or_else(|| dir.manifest.repository.clone());
                    let c = Candidate {
                        manifest: dir.manifest.clone(),
                        sha256,
                        source,
                    };
                    records.insert(
                        c.id().to_string(),
                        PluginRecord {
                            candidate: Some(c.clone()),
                            rejected_manifest: None,
                            rejected_source: None,
                            dir: dir.path.clone(),
                            state: PluginState::Inactive,
                            icon_svg,
                            pinned,
                            can_rollback,
                        },
                    );
                    candidates.push(c);
                }
                Err(e) => {
                    let source = install_state
                        .as_ref()
                        .map(InstallState::source_label)
                        .unwrap_or_else(|| dir.manifest.repository.clone());
                    records.insert(
                        dir.manifest.id.clone(),
                        PluginRecord {
                            candidate: None,
                            rejected_manifest: Some(dir.manifest.clone()),
                            rejected_source: Some(source),
                            dir: dir.path.clone(),
                            state: PluginState::Rejected {
                                reason: e.to_string(),
                            },
                            icon_svg,
                            pinned,
                            can_rollback,
                        },
                    );
                }
            }
        }
        for (dir, err) in &scan.incompatible {
            if records.contains_key(&dir.manifest.id) {
                continue;
            }
            let local_only = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if local_only {
                continue;
            }
            let install_state = InstallState::load(&self.dirs.data, &dir.manifest.id);
            let source = install_state
                .as_ref()
                .map(InstallState::source_label)
                .unwrap_or_else(|| dir.manifest.repository.clone());
            let pinned = install_state.as_ref().is_some_and(|st| st.pinned);
            let can_rollback = has_rollback_snapshot(&self.dirs.plugins(), &dir.manifest.id);
            let icon_svg = read_plugin_icon_svg(&dir.path, &dir.manifest);
            records.insert(
                dir.manifest.id.clone(),
                PluginRecord {
                    candidate: None,
                    rejected_manifest: Some(dir.manifest.clone()),
                    rejected_source: Some(source),
                    dir: dir.path.clone(),
                    state: PluginState::Rejected {
                        reason: err.to_string(),
                    },
                    icon_svg,
                    pinned,
                    can_rollback,
                },
            );
        }
        let before_entries = scan_index.entries.len();
        scan_index.retain_plugins(&seen_ids);
        if scan_index_dirty || scan_index.entries.len() != before_entries {
            let _ = scan_index.save(&scan_index_path);
        }
        let active: BTreeSet<String> = self.config().active_plugins.iter().cloned().collect();
        let report = {
            let ledger = lock(&self.ledger);
            gate(&candidates, &active, &ledger, host_version())
        };

        let loaded: HashMap<String, String> = self
            .loader
            .loaded()
            .into_iter()
            .map(|l| (l.id, l.sha256))
            .collect();
        let mut keep = HashSet::new();
        let mut lifecycle_events: Vec<Value> = Vec::new();
        let mut reloaded_ids: Vec<String> = Vec::new();
        let mut protocol_changed = false;
        for (id, rec) in &mut records {
            let Some(c) = rec.candidate.as_ref() else {
                continue;
            };
            let is_observer = c.manifest.modules.iter().any(|m| m.slot == Slot::Observer);
            let slot_name = c
                .manifest
                .modules
                .first()
                .map_or("unknown", |m| m.slot.as_str());
            match report.outcome(id) {
                Some(GateOutcome::Ready) if self.safe_mode => {
                    rec.state = PluginState::Failed {
                        reason: "宿主处于安全模式，跳过插件加载".into(),
                    };
                }
                Some(GateOutcome::Ready) if c.manifest.kind == PluginKind::Declarative => {
                    rec.state = PluginState::Active { instantiated: true };
                }
                Some(GateOutcome::Ready) => {
                    let (action, result) = match loaded.get(id) {
                        Some(sha) if *sha == c.sha256 => (None, Ok(())),
                        Some(_) => {
                            if is_observer {
                                self.pipeline
                                    .drain_observer(id, pipeline::OBSERVER_DRAIN_BUDGET)
                                    .await;
                            }
                            (
                                Some("reloaded"),
                                self.loader.reload(&rec.dir, c).await.map(|_| ()),
                            )
                        }
                        None => (
                            Some("activated"),
                            self.loader.activate(&rec.dir, c).await.map(|_| ()),
                        ),
                    };
                    rec.state = match result {
                        Ok(()) => {
                            keep.insert(id.clone());
                            let info = self.loader.loaded_info(id);
                            let instantiated = info.as_ref().is_some_and(|l| l.instantiated);
                            if let Some(act) = action {
                                if act == "reloaded" {
                                    reloaded_ids.push(id.clone());
                                }
                                if slot_name == "protocol" {
                                    protocol_changed = true;
                                }
                                lifecycle_events.push(json!({
                                    "plugin_id": id,
                                    "slot": slot_name,
                                    "action": act,
                                    "generation": info.as_ref().map_or(0, |l| l.generation),
                                    "reason": Value::Null,
                                }));
                            }
                            PluginState::Active { instantiated }
                        }
                        Err(e) if e.code() == "quarantined" => {
                            if slot_name == "protocol" {
                                protocol_changed = true;
                            }
                            lifecycle_events.push(json!({
                                "plugin_id": id,
                                "slot": slot_name,
                                "action": "quarantined",
                                "generation": 0,
                                "reason": e.to_string(),
                            }));
                            PluginState::Quarantined
                        }
                        Err(e) => {
                            let reason = e.to_string();
                            tracing::warn!(
                                target: "gateway",
                                plugin = %id,
                                slot = %slot_name,
                                "插件加载失败：{reason}"
                            );
                            PluginState::Failed { reason }
                        }
                    };
                }
                Some(GateOutcome::PendingConfirmation(reasons)) => {
                    rec.state = PluginState::PendingConfirmation {
                        reasons: reasons.iter().map(|r| format!("{r:?}")).collect(),
                    };
                }
                Some(GateOutcome::Rejected(r)) => {
                    rec.state = PluginState::Rejected {
                        reason: format!("{r:?}"),
                    };
                }
                _ => rec.state = PluginState::Inactive,
            }
        }
        let mut loaded_ids: Vec<&String> = loaded.keys().collect();
        zenpie_x::sort::sort_by(&mut loaded_ids, |a, b| a.cmp(b));
        for id in loaded_ids {
            if !keep.contains(id) {
                if self.loader.has_slot(id, Slot::Observer) {
                    self.pipeline
                        .drain_observer(id, pipeline::OBSERVER_DRAIN_BUDGET)
                        .await;
                }
                let was_protocol = self.loader.has_slot(id, Slot::Protocol);
                self.loader.deactivate(id).await;
                if was_protocol {
                    protocol_changed = true;
                }
                lifecycle_events.push(json!({
                    "plugin_id": id,
                    "slot": if was_protocol { "protocol" } else { "unknown" },
                    "action": "deactivated",
                    "generation": 0,
                    "reason": Value::Null,
                }));
            }
        }
        let changed: Vec<Value> = records
            .iter()
            .map(|(id, r)| json!({"id": id, "state": zenpie_x::json::to_value(&r.state).unwrap_or(Value::Null)}))
            .collect();
        *lock(&self.plugins) = records;

        let active_mws = self.loader.loaded_for_slot(Slot::Middleware);
        let active_obs = self.loader.loaded_for_slot(Slot::Observer);
        let need_pipeline_sync = {
            let cfg = self.config();
            active_mws
                .iter()
                .any(|id| !cfg.pipeline.middlewares.iter().any(|m| &m.plugin_id == id))
                || active_obs
                    .iter()
                    .any(|id| !cfg.pipeline.observers.iter().any(|o| &o.plugin_id == id))
        };
        if need_pipeline_sync {
            {
                let mut edit = self.begin_config_edit("pipeline.auto_registered");
                for id in &active_mws {
                    edit.config.pipeline.ensure_middleware(id);
                }
                for id in &active_obs {
                    edit.config.pipeline.ensure_observer(id);
                }
                let _ = edit.commit();
            }
            self.emit("pipeline.updated", json!({"source": "auto_registered"}));
        }

        self.pipeline.reconcile_observers(self).await;

        if protocol_changed {
            self.protocol.invalidate_cache();
            self.emit("protocol.updated", json!({"source": "plugin_lifecycle"}));
        } else if !lifecycle_events.is_empty() {
            self.protocol.invalidate_provider_endpoints();
        }
        if !lifecycle_events.is_empty() {
            self.revision.fetch_add(1, Ordering::SeqCst);
            self.discovery_generation.fetch_add(1, Ordering::SeqCst);
            zenpie_host::discovery::UpdateSummaryCache::invalidate(&self.dirs.cache);
            lock(&self.effort_clamp).clear();
            self.quota_cache.invalidate();
            for pid in &reloaded_ids {
                self.provider_models.invalidate_plugin(pid);
            }
        }
        self.reconcile_inactive_provider_plugins(&BTreeSet::new(), &prev_active_providers);

        for ev in lifecycle_events {
            self.pipeline.emit_event(self, "plugin.lifecycle", ev, &[]);
        }
        self.emit("plugin.state_changed", Value::Array(changed));
        Ok(())
    }

    pub(crate) fn reconcile_inactive_provider_plugins(
        &self,
        extra_removed: &BTreeSet<String>,
        prev_active_providers: &BTreeSet<String>,
    ) {
        if self.safe_mode {
            return;
        }
        let cfg_now = self.config();
        let next_active_providers = crate::gateway::provider_models::active_provider_plugins(self);
        let protected_plugins = crate::gateway::provider_models::protected_provider_plugins(
            self,
            &cfg_now,
            extra_removed,
        );
        let evicted = self.provider_models.retain_plugins(&protected_plugins);
        let deactivated_providers: BTreeSet<String> = prev_active_providers
            .iter()
            .filter(|id| !protected_plugins.contains(*id))
            .cloned()
            .collect();
        let mut explicitly_removed = extra_removed.clone();
        explicitly_removed.extend(deactivated_providers.iter().cloned());
        explicitly_removed.extend(evicted.iter().map(|(pid, _)| pid.clone()));
        for info in self.plugin_infos() {
            if !info.enabled && info.slots.iter().any(|sl| sl.slot == "provider") {
                explicitly_removed.insert(info.id);
            }
        }
        let prune_unlisted = !next_active_providers.is_empty();
        let router_id = self.bus.active(Slot::Router).map(|a| a.plugin_id);
        let mut preview_cfg = (*cfg_now).clone();
        let preview_pruned = crate::gateway::provider_models::prune_inactive_plugin_routes(
            &mut preview_cfg,
            router_id.as_deref(),
            &protected_plugins,
            &explicitly_removed,
            prune_unlisted,
        );
        let pruned = if preview_pruned > 0 {
            let mut edit = self.begin_config_edit("router.plugin_pruned");
            let pruned = crate::gateway::provider_models::prune_inactive_plugin_routes(
                &mut edit.config,
                router_id.as_deref(),
                &protected_plugins,
                &explicitly_removed,
                prune_unlisted,
            );
            if edit.commit().is_ok() { pruned } else { 0 }
        } else {
            0
        };
        if pruned > 0 {
            self.emit(
                "router.changed",
                json!({"source": "plugin_lifecycle", "pruned": pruned}),
            );
        }
        if !evicted.is_empty() {
            for (plugin_id, provider_id) in &evicted {
                self.emit(
                    "provider.models_updated",
                    json!({
                        "plugin_id": plugin_id,
                        "provider_id": provider_id,
                        "count": 0,
                        "removed": true,
                    }),
                );
            }
        } else if pruned > 0 || !deactivated_providers.is_empty() {
            self.emit(
                "provider.models_updated",
                json!({
                    "source": "plugin_lifecycle",
                    "removed": true,
                    "pruned_routes": pruned,
                }),
            );
        }
    }

    pub(crate) fn plugin_infos(&self) -> Vec<PluginInfo> {
        let active: HashSet<String> = self.config().active_plugins.iter().cloned().collect();
        let mut out: Vec<PluginInfo> = lock(&self.plugins)
            .iter()
            .map(|(id, rec)| {
                let m = rec
                    .candidate
                    .as_ref()
                    .map(|c| &c.manifest)
                    .or(rec.rejected_manifest.as_ref());
                PluginInfo {
                    id: id.clone(),
                    name: m.map_or_else(|| id.clone(), |m| m.name.clone()),
                    description: m.map_or_else(String::new, |m| m.description.clone()),
                    version: m.map_or_else(String::new, |m| m.version.clone()),
                    kind: m.map_or_else(String::new, |m| m.kind.as_str().to_string()),
                    slots: m.map_or_else(Vec::new, |m| {
                        m.modules
                            .iter()
                            .map(|md| SlotInfo {
                                slot: md.slot.as_str().to_string(),
                                cardinality: format!("{:?}", md.cardinality).to_lowercase(),
                            })
                            .collect()
                    }),
                    sha256: rec.candidate.as_ref().map(|c| c.sha256.clone()),
                    source: rec
                        .candidate
                        .as_ref()
                        .map(|c| c.source.clone())
                        .or_else(|| rec.rejected_source.clone())
                        .unwrap_or_default(),
                    enabled: active.contains(id),
                    state: rec.state.clone(),
                    ui: m.and_then(|m| m.ui.as_ref()).map(|ui| PluginUi {
                        nav_slot: match ui.nav_slot {
                            NavSlot::Capability => "capability".into(),
                            NavSlot::None => "none".into(),
                        },
                        layout: ui.layout.clone(),
                        label: ui.label.clone(),
                    }),
                    capabilities: m
                        .map(|m| zenpie_x::json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                    icon_svg: rec.icon_svg.clone(),
                    pinned: rec.pinned,
                    can_rollback: rec.can_rollback,
                    host: zenpie_api::PluginHostKind::Gateway,
                    ui_label: m
                        .and_then(|m| m.ui.as_ref())
                        .and_then(|ui| ui.label.clone()),
                    agent_paths: Vec::new(),
                }
            })
            .collect();
        if let Some(local_host) = &self.local_host {
            for p in local_host.plugins() {
                if out.iter().any(|existing| existing.id == p.id) {
                    continue;
                }
                let state = match p.state {
                    zenpie_agent::LocalState::Active => PluginState::Active { instantiated: true },
                    zenpie_agent::LocalState::Inactive => PluginState::Inactive,
                    zenpie_agent::LocalState::PendingConfirmation { reasons } => {
                        PluginState::PendingConfirmation { reasons }
                    }
                    zenpie_agent::LocalState::Rejected { reason } => {
                        PluginState::Rejected { reason }
                    }
                    zenpie_agent::LocalState::Failed { reason } => PluginState::Failed { reason },
                    _ => PluginState::Inactive,
                };
                out.push(PluginInfo {
                    id: p.id,
                    name: p.name,
                    description: p.description,
                    version: p.version,
                    kind: p.kind,
                    slots: p
                        .slots
                        .into_iter()
                        .map(|slot| {
                            let cardinality = if slot == "skills" {
                                "exclusive"
                            } else {
                                "multi"
                            }
                            .to_string();
                            SlotInfo { slot, cardinality }
                        })
                        .collect(),
                    sha256: p.sha256,
                    source: p.source,
                    enabled: p.enabled,
                    state,
                    ui: p.ui_label.as_ref().map(|label| PluginUi {
                        nav_slot: "none".into(),
                        layout: None,
                        label: Some(label.clone()),
                    }),
                    capabilities: p.capabilities,
                    icon_svg: p.icon_svg,
                    pinned: p.pinned,
                    can_rollback: p.can_rollback,
                    host: zenpie_api::PluginHostKind::Local,
                    ui_label: p.ui_label,
                    agent_paths: p.agent_paths,
                });
            }
        }
        zenpie_x::sort::sort_by(&mut out, |a, b| a.id.cmp(&b.id));
        out
    }

    pub(crate) async fn confirm_plugin(
        self: &Arc<Self>,
        id: &str,
        expected_sha256: &str,
    ) -> Result<(), GatewayError> {
        if self.is_local_plugin(id)
            && let Some(host) = &self.local_host
        {
            host.confirm(id, expected_sha256)
                .await
                .map_err(|e| GatewayError::Invalid(e.to_string()))?;
            self.on_plugin_mutated(id, false, "plugin.state_changed", json!([{"id": id}]));
            return Ok(());
        }
        let (dir, mut candidate) = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            let c = rec
                .candidate
                .clone()
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            (rec.dir.clone(), c)
        };
        let verified_sha = digest_dir(&dir, &candidate.manifest)
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        candidate.sha256 = verified_sha;
        if candidate.sha256 != expected_sha256 {
            return Err(GatewayError::Invalid(format!(
                "确认的摘要 {expected_sha256} 与当前包 {} 不一致，请重新查看权限",
                candidate.sha256
            )));
        }
        self.mutate_ledger(&mut |ledger| {
            ledger.confirm(&candidate);
            true
        })?;
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.refresh_plugins().await
    }

    pub(crate) async fn set_enabled(
        self: &Arc<Self>,
        id: &str,
        enabled: bool,
    ) -> Result<(), GatewayError> {
        if self.is_local_plugin(id)
            && let Some(host) = &self.local_host
        {
            host.set_enabled(id, enabled)
                .await
                .map_err(|e| GatewayError::Invalid(e.to_string()))?;
            self.on_plugin_mutated(
                id,
                false,
                "plugin.state_changed",
                json!([{"id": id, "enabled": enabled}]),
            );
            return Ok(());
        }
        if !lock(&self.plugins).contains_key(id) {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        {
            let mut edit = self.begin_config_edit(if enabled {
                "plugin.enabled"
            } else {
                "plugin.disabled"
            });
            edit.config.active_plugins.retain(|p| p != id);
            if enabled {
                edit.config.active_plugins.push(id.to_string());
                edit.config.active_plugins.sort();
            }
            edit.commit()?;
        }
        if enabled {
            let _ = self.guard.release(id);
        }
        self.refresh_plugins().await
    }

    pub(crate) fn on_plugin_mutated(
        &self,
        id: &str,
        binary_changed: bool,
        event: &str,
        data: Value,
    ) {
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.discovery_generation.fetch_add(1, Ordering::SeqCst);
        zenpie_host::discovery::UpdateSummaryCache::invalidate(&self.dirs.cache);
        if binary_changed {
            lock(&self.effort_clamp).clear();
            self.quota_cache.invalidate();
            self.protocol.invalidate_provider_endpoints();
            self.provider_models.invalidate_plugin(id);
        }
        self.emit(event, data);
    }

    pub(crate) async fn reload_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
        if self.is_local_plugin(id)
            && let Some(host) = &self.local_host
        {
            host.reload_plugin(id)
                .await
                .map_err(|e| GatewayError::Invalid(e.to_string()))?;
            self.on_plugin_mutated(id, true, "plugin.reloaded", json!({"id": id}));
            return Ok(());
        }
        let _refresh_guard = self.refresh_lock.lock().await;
        let _ = self.guard.release(id);
        let (dir, candidate) = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            (rec.dir.clone(), rec.candidate.clone())
        };
        let c = candidate.ok_or_else(|| GatewayError::Invalid(format!("插件 {id} 不可加载")))?;
        let is_observer = c.manifest.modules.iter().any(|m| m.slot == Slot::Observer);
        if is_observer {
            self.pipeline
                .drain_observer(id, pipeline::OBSERVER_DRAIN_BUDGET)
                .await;
        }
        let report = self
            .loader
            .reload(&dir, &c)
            .await
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        if let Some(rec) = lock(&self.plugins).get_mut(id) {
            rec.state = PluginState::Active { instantiated: true };
        }
        self.protocol.invalidate_cache();
        if is_observer {
            self.pipeline.reconcile_observers(self).await;
        }
        let slot_name = c
            .manifest
            .modules
            .first()
            .map_or("unknown", |m| m.slot.as_str());
        self.pipeline.emit_event(
            self,
            "plugin.lifecycle",
            json!({
                "plugin_id": id,
                "slot": slot_name,
                "action": "reloaded",
                "generation": report.new_generation,
                "reason": Value::Null,
            }),
            &[],
        );
        self.on_plugin_mutated(id, true, "plugin.reloaded", json!({"id": id}));
        Ok(())
    }

    pub(super) fn dispatch_background_wakes(&self, event: &str, data: &Value) {
        let what = data.get("what").and_then(Value::as_str);
        match event {
            "keypool.changed"
            | "plugin.state_changed"
            | "plugin.reloaded"
            | "plugin.updated"
            | "plugin.rolled_back"
            | "plugin.settings_changed" => {
                self.bump_mcp_cache_epoch();
                self.models_wake.notify_one();
                self.quota_cache.notify_activity();
                self.provider_oauth.notify_wake();
            }
            "provider.models_updated" | "peer.catalog_changed" | "peer.state_changed" => {
                self.bump_mcp_cache_epoch();
            }
            "network.updated" => {
                self.bump_mcp_cache_epoch();
                self.plugin_sync_wake.notify_one();
                self.ota.notify_wake();
            }
            "plugin.sources_changed" => {
                self.plugin_sync_wake.notify_one();
            }
            "storage.changed" => {
                self.models_wake.notify_one();
            }
            "sync.status_changed" if what == Some("config.updated") => {
                self.sync_wake.notify_one();
            }
            "config.changed" => match what {
                Some("peer.added" | "peer.updated" | "peer.removed") => {
                    self.peer_wake.notify_one();
                }
                Some("plugin.enabled") => {
                    self.models_wake.notify_one();
                    self.quota_cache.notify_activity();
                    self.provider_oauth.notify_wake();
                }
                Some("sync.imported") => {
                    self.peer_wake.notify_one();
                    self.models_wake.notify_one();
                    self.quota_cache.notify_activity();
                    self.provider_oauth.notify_wake();
                    self.plugin_sync_wake.notify_one();
                    self.ota.notify_wake();
                }
                _ => {}
            },
            _ => {}
        }
    }
}
