//! 插件目录扫描、安全门禁对账、激活/热重载生命周期与状态查询。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use zenpie_api::{PluginInfo, PluginState, PluginUi, SlotInfo};
use zenpie_host::discovery::{InstallState, has_rollback_snapshot};
use zenpie_host::{
    Candidate, GateOutcome, NavSlot, PluginKind, ScanIndex, Slot, digest_dir, digest_dir_cached,
    gate, read_plugin_icon_svg, scan_root,
};

use super::{PluginRecord, Shared, host_version, lock};
use crate::gateway::{GatewayError, pipeline};

impl Shared {
    /// Stage 0–2 → 上线：扫描插件目录、守门、按启用集合激活 / 重载 / 停用。
    ///
    /// 只管网关槽位插件；`skills` / `agent` 插件由桌面端的 `zenpie-agent` 加载（见 ADR-0020）。
    pub async fn refresh_plugins(self: &Arc<Self>) -> Result<(), GatewayError> {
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
            // L1 扫描快检：文件未变直接命中缓存；任一元信息变动立即全量重算
            match digest_dir_cached(&dir.path, &dir.manifest, &mut scan_index, false) {
                Ok((sha256, hit)) => {
                    if !hit {
                        scan_index_dirty = true;
                    }
                    // 当 `plugin-state/<id>.json` 缺失（如同步或迁移）但信任账本已信任相同 sha256 时，
                    // 复用已信任来源，避免误报 `PendingConfirmation(SourceChanged)`。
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
        // 保留 ABI / decl 不兼容（如旧版 0.1.0）的网关插件为 Rejected 展示项：
        // `candidate: None` 保证绝不进入 `gate`/`Loader`，同时让桌面端与更新检查能发现并升级至 1.0.x。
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

        let loaded: BTreeMap<String, String> = self
            .loader
            .loaded()
            .into_iter()
            .map(|l| (l.id, l.sha256))
            .collect();
        let mut keep = BTreeSet::new();
        let mut lifecycle_events: Vec<Value> = Vec::new();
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
                            let info = self.loader.loaded().into_iter().find(|l| &l.id == id);
                            let instantiated = info.as_ref().is_some_and(|l| l.instantiated);
                            if let Some(act) = action {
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
        for id in loaded.keys() {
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
            .map(|(id, r)| json!({"id": id, "state": serde_json::to_value(&r.state).unwrap_or(Value::Null)}))
            .collect();
        *lock(&self.plugins) = records;

        // 10-middleware-and-observer.md：新激活的 middleware / observer 插件默认追加到 pipeline 末尾，确保顺序确定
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
            let _ = self.mutate_config("pipeline.auto_registered", |cfg| {
                for id in &active_mws {
                    cfg.pipeline.ensure_middleware(id);
                }
                for id in &active_obs {
                    cfg.pipeline.ensure_observer(id);
                }
                Ok(())
            });
            self.emit("pipeline.updated", json!({"source": "auto_registered"}));
        }

        // 同步观察者后台工作协程
        self.pipeline.reconcile_observers(self).await;

        if protocol_changed {
            self.protocol.invalidate_cache();
            self.emit("protocol.updated", json!({"source": "plugin_lifecycle"}));
        } else if !lifecycle_events.is_empty() {
            self.protocol.invalidate_provider_endpoints();
        }
        if !lifecycle_events.is_empty() {
            self.quota_cache.invalidate();
        }
        self.reconcile_inactive_provider_plugins(&BTreeSet::new(), &prev_active_providers);

        for ev in lifecycle_events {
            self.pipeline.emit_event(self, "plugin.lifecycle", ev, &[]);
        }
        self.emit("plugin.state_changed", Value::Array(changed));
        Ok(())
    }

    /// 插件生命周期变更（停用、卸载或启动对账）后立即驱逐已停用/已卸载 provider 插件的
    /// 模型缓存并清理指向它们的陈旧路由候选，同步推送 `provider.models_updated` 与 `router.changed`。
    ///
    /// 安全模式下完全跳过；仍位于 `cfg.active_plugins` 或已启用但暂处于 `PendingConfirmation` /
    /// `Failed` / `Quarantined` / 热更新自动回滚中的插件受保护，不误删其磁盘路由与缓存。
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
            self.mutate_config("router.plugin_pruned", |cfg| {
                Ok(
                    crate::gateway::provider_models::prune_inactive_plugin_routes(
                        cfg,
                        router_id.as_deref(),
                        &protected_plugins,
                        &explicitly_removed,
                        prune_unlisted,
                    ),
                )
            })
            .unwrap_or(0)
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

    /// 插件概览。
    pub fn plugin_infos(&self) -> Vec<PluginInfo> {
        let active: BTreeSet<String> = self.config().active_plugins.iter().cloned().collect();
        lock(&self.plugins)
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
                        .map(|m| serde_json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                    icon_svg: rec.icon_svg.clone(),
                    pinned: rec.pinned,
                    can_rollback: rec.can_rollback,
                }
            })
            .collect()
    }

    /// 用户确认当前摘要：写入信任账本。`expected_sha256` 必须等于真字节复核结果（防 TOCTOU，09-persistence-and-caching.md）。
    pub async fn confirm_plugin(
        self: &Arc<Self>,
        id: &str,
        expected_sha256: &str,
    ) -> Result<(), GatewayError> {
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
        // Stage 2 确认前强制做真字节联合哈希复核，绝不因 L1 快检削弱安全门禁
        let verified_sha = digest_dir(&dir, &candidate.manifest)
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        candidate.sha256 = verified_sha;
        if candidate.sha256 != expected_sha256 {
            return Err(GatewayError::Invalid(format!(
                "确认的摘要 {expected_sha256} 与当前包 {} 不一致，请重新查看权限",
                candidate.sha256
            )));
        }
        lock(&self.ledger).confirm(&candidate);
        self.save_ledger()?;
        self.revision.fetch_add(1, Ordering::SeqCst);
        self.refresh_plugins().await
    }

    /// 启用 / 停用插件。
    pub async fn set_enabled(
        self: &Arc<Self>,
        id: &str,
        enabled: bool,
    ) -> Result<(), GatewayError> {
        if !lock(&self.plugins).contains_key(id) {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        self.mutate_config(
            if enabled {
                "plugin.enabled"
            } else {
                "plugin.disabled"
            },
            |cfg| {
                cfg.active_plugins.retain(|p| p != id);
                if enabled {
                    cfg.active_plugins.push(id.to_string());
                    cfg.active_plugins.sort();
                }
                Ok(())
            },
        )?;
        if enabled {
            let _ = self.guard.release(id);
        }
        self.refresh_plugins().await
    }

    /// 强制热重载（同一摘要也重建新一代）。
    pub async fn reload_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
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
            // Stage 6 热重载前先排空旧代观察者队列并执行最终 flush()（10-middleware-and-observer.md）
            self.pipeline
                .drain_observer(id, pipeline::OBSERVER_DRAIN_BUDGET)
                .await;
        }
        let report = self
            .loader
            .reload(&dir, &c)
            .await
            .map_err(|e| GatewayError::Invalid(e.to_string()))?;
        self.protocol.invalidate_cache();
        self.protocol.invalidate_provider_endpoints();
        self.quota_cache.invalidate();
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
        self.emit("plugin.reloaded", json!({"id": id}));
        Ok(())
    }

    /// 将真实发出的网关生命周期事件路由到对应的后台专用 `Notify`，彻底隔离高频 SSE 流与后台调度。
    pub(super) fn dispatch_background_wakes(&self, event: &str, data: &Value) {
        let what = data.get("what").and_then(Value::as_str);
        match event {
            "keypool.changed"
            | "plugin.state_changed"
            | "plugin.reloaded"
            | "plugin.updated"
            | "plugin.rolled_back"
            | "plugin.settings_changed" => {
                self.models_wake.notify_one();
                self.quota_cache.notify_activity();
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
                }
                Some("sync.imported") => {
                    self.peer_wake.notify_one();
                    self.models_wake.notify_one();
                    self.quota_cache.notify_activity();
                }
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use zenpie_core::config::GatewayConfig;
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::HostPolicy;
    use zenpie_host::bus::SlotBus;
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::{HttpPolicy, SettingsProvider};
    use zenpie_x::dirs::Dirs;

    #[tokio::test]
    async fn monitor_events_push_immediately_and_coalesce_bursts() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
        dirs.ensure().expect("ensure");
        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(SharedInit {
            dirs,
            instance_id: "inst_sse_test".into(),
            key: MasterKey::from_bytes([7u8; 32]),
            config: GatewayConfig::default(),
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard: crash_guard,
            safe_mode: false,
        })
        .expect("shared");

        // 无订阅者时零推送、不挂起任务
        shared.logs.record_gateway("info", "test", "no subscriber");
        assert!(!shared.monitor_pending.load(Ordering::Acquire));

        let mut rx = shared.events.subscribe();
        shared.logs.record_gateway("info", "test", "first log");
        let first = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("first event immediate")
            .expect("ok");
        assert_eq!(first.event, "monitor.updated");
        assert_eq!(first.data["kind"], "log");

        // 250ms 窗口内突发多条日志与追踪 → 合并为 1 条尾随事件
        for i in 0..10 {
            shared
                .logs
                .record_gateway("info", "burst", format!("line {i}"));
        }
        shared.notify_monitor("trace");

        let trailing = tokio::time::timeout(std::time::Duration::from_millis(600), rx.recv())
            .await
            .expect("trailing coalesced event")
            .expect("ok");
        assert_eq!(trailing.event, "monitor.updated");
        assert_eq!(trailing.data["kind"], "coalesced");
        assert!(
            rx.try_recv().is_err(),
            "突发写入应合并为单次尾随推送，避免事件风暴"
        );
    }

    #[test]
    fn config_settings_synthesizes_router_for_active_router_without_legacy_mirror() {
        use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig};
        use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

        struct DummyRouter;
        impl SlotHandler for DummyRouter {
            fn invoke<'a>(
                &'a self,
                _ctx: &'a CallContext,
                _method: &'a str,
                _payload: &'a [u8],
            ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
                Box::pin(async { Ok(b"[]".to_vec()) })
            }
        }

        let mut cfg = GatewayConfig::default();
        cfg.router.routes.push(RouteGroupConfig {
            name: "gpt-4o".into(),
            candidates: vec![RouteCandidateConfig {
                plugin: Some("provider-alpha".into()),
                provider: Some("openai".into()),
                model: "gpt-4o-2024-11-20".into(),
                ..RouteCandidateConfig::default()
            }],
            ..RouteGroupConfig::default()
        });
        cfg.router.aliases.insert("fast".into(), "gpt-4o".into());
        cfg.router.default_route = Some("gpt-4o".into());

        // 不调用 sync_router_legacy_mirror()，仅在 plugin_settings 中存放插件私有键与过期的 default_route
        cfg.plugin_settings.insert(
            "primary-router".into(),
            BTreeMap::from([(
                "default".into(),
                json!({
                    "affinity_capacity": 4096,
                    "default_route": "stale-route"
                }),
            )]),
        );

        let config = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
        let bus = Arc::new(SlotBus::new());
        let provider = ConfigSettings {
            config: Arc::clone(&config),
            bus: Arc::clone(&bus),
            revision: None,
            router_cache: arc_swap::ArcSwapOption::empty(),
        };

        // 1. 总线未激活该路由插件时，不注入路由字段；激活后立即合成 cfg.router + 私有键
        let unrouted = provider
            .settings("primary-router", "default", None)
            .expect("unrouted settings");
        assert_eq!(unrouted["default_route"], "stale-route");

        bus.activate(Slot::Router, "primary-router", Arc::new(DummyRouter))
            .expect("activate primary-router");
        let merged = provider
            .settings("primary-router", "default", None)
            .expect("primary-router settings");
        assert_eq!(merged["affinity_capacity"], 4096);
        assert_eq!(merged["default_route"], "gpt-4o");
        assert_eq!(merged["aliases"]["fast"], "gpt-4o");
        assert_eq!(merged["routes"][0]["name"], "gpt-4o");

        let update_cfg = |f: &dyn Fn(&mut GatewayConfig)| {
            let mut next = (**config.load()).clone();
            f(&mut next);
            config.store(Arc::new(next));
        };

        // 2. 清空 cfg.router.default_route 后，过期的 stale-route 不会残留泄漏
        update_cfg(&|c| c.router.default_route = None);
        let cleared = provider
            .settings("primary-router", "default", None)
            .expect("cleared default_route");
        assert!(cleared.get("default_route").is_none());
        assert_eq!(cleared["affinity_capacity"], 4096);

        // 3. 切换激活社区 Slot::Router 插件后，社区路由插件自动获得合成后的 cfg.router，非活跃插件不受污染
        update_cfg(&|c| {
            c.plugin_settings.insert(
                "community-router".into(),
                BTreeMap::from([("default".into(), json!({"custom_flag": true}))]),
            );
        });
        bus.activate(Slot::Router, "community-router", Arc::new(DummyRouter))
            .expect("activate community-router");
        let comm = provider
            .settings("community-router", "default", None)
            .expect("community-router settings");
        assert_eq!(comm["custom_flag"], true);
        assert_eq!(comm["routes"][0]["name"], "gpt-4o");

        // 4. 当 cfg.router 为空时，不注入空 routes 数组，保持测试夹具插件的原始 plugin_settings
        update_cfg(&|c| {
            c.router = zenpie_core::router::RouterConfig::default();
            c.plugin_settings.insert(
                "community-router".into(),
                BTreeMap::from([("default".into(), json!({"router_mode": "decision_fixture"}))]),
            );
        });
        let raw_fixture = provider
            .settings("community-router", "default", None)
            .expect("fixture settings");
        assert_eq!(raw_fixture, json!({"router_mode": "decision_fixture"}));
    }

    #[tokio::test]
    async fn gateway_accepts_tools_slot_exposes_description_and_kebab_plugin_kind() {
        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
        dirs.ensure().expect("ensure");

        // 安装一个 Slot::Tools 声明式插件和一个被无头策略拒绝的 RustDylib 插件（验证 "rust-dylib" 连字符形态）
        let tools_dir = dirs.plugins().join("tool-migrator");
        std::fs::create_dir_all(&tools_dir).expect("mkdir tools");
        std::fs::write(
            tools_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "tool-migrator"
name = "Config Migrator"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "迁移旧版配置与清理孤儿插件目录的独立工具"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write tools manifest");

        let dylib_dir = dirs.plugins().join("tool-native");
        std::fs::create_dir_all(&dylib_dir).expect("mkdir dylib");
        std::fs::write(dylib_dir.join("plugin.dylib"), b"stub-dylib").expect("write stub dylib");
        std::fs::write(
            dylib_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "tool-native"
name = "Native Tool"
version = "0.0.1"
abi_version = "1.0"
kind = "rust-dylib"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "原生动态库工具"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write dylib manifest");

        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(SharedInit {
            dirs,
            instance_id: "inst_tools_test".into(),
            key: MasterKey::from_bytes([9u8; 32]),
            config: GatewayConfig::default(),
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard: crash_guard,
            safe_mode: false,
        })
        .expect("shared");
        shared.refresh_plugins().await.expect("refresh");

        let infos = shared.plugin_infos();
        let tools_info = infos
            .iter()
            .find(|p| p.id == "tool-migrator")
            .expect("tool-migrator listed");
        assert_eq!(
            tools_info.description,
            "迁移旧版配置与清理孤儿插件目录的独立工具"
        );
        assert_eq!(tools_info.kind, "declarative");
        assert_eq!(tools_info.slots.len(), 1);
        assert_eq!(tools_info.slots[0].slot, "tools");
        assert_eq!(tools_info.slots[0].cardinality, "multi");

        let dylib_info = infos
            .iter()
            .find(|p| p.id == "tool-native")
            .expect("tool-native listed");
        assert_eq!(dylib_info.kind, "rust-dylib");
        assert_eq!(dylib_info.description, "原生动态库工具");

        // 确认并启用 tool-migrator：应正常进入 Active，且绝不污染 MCP 或中间件/观察者管线
        let sha = tools_info.sha256.clone().expect("sha256");
        shared
            .confirm_plugin("tool-migrator", &sha)
            .await
            .expect("confirm");
        shared
            .set_enabled("tool-migrator", true)
            .await
            .expect("enable");

        let active_info = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "tool-migrator")
            .expect("active tool-migrator");
        assert!(active_info.enabled);
        assert!(matches!(
            active_info.state,
            PluginState::Active { instantiated: true }
        ));
        assert!(!shared.mcp_enabled(), "tools 槽位与 MCP 完全独立");
        assert!(shared.config().pipeline.middlewares.is_empty());
        assert!(shared.config().pipeline.observers.is_empty());

        shared
            .set_enabled("tool-migrator", false)
            .await
            .expect("disable");
        let disabled_info = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "tool-migrator")
            .expect("disabled tool-migrator");
        assert!(!disabled_info.enabled);
        assert_eq!(disabled_info.state, PluginState::Inactive);
    }

    #[tokio::test]
    async fn enabled_failed_provider_plugin_preserves_routes_and_model_cache() {
        use zenpie_api::ProviderModelItem;
        use zenpie_core::router::RouterConfig;

        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("dirs");

        // Install a broken Wasm provider plugin (enabled + confirmed -> enters PluginState::Failed
        // during refresh_plugins, simulating a failed hot-update right before auto-rollback).
        let pdir = dirs.plugins().join("provider-broken");
        std::fs::create_dir_all(&pdir).expect("mkdir");
        std::fs::write(
            pdir.join("plugin.toml"),
            "schema_version = 1\nid = \"provider-broken\"\nname = \"Broken\"\nversion = \"1.0.0\"\n\
             abi_version = \"1.0\"\nkind = \"wasm\"\nactivation = \"eager\"\n\
             repository = \"https://github.com/example/provider-broken\"\ndescription = \"broken\"\n\
             [[modules]]\nslot = \"provider\"\nname = \"default\"\ncardinality = \"multi\"\n\
             wasm = \"plugin.wasm\"\n",
        )
        .expect("manifest");
        std::fs::write(pdir.join("plugin.wasm"), b"not-a-valid-wasm").expect("bad wasm");

        let crash_guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
        let shared = Shared::new(SharedInit {
            dirs,
            instance_id: "inst_failed_protect".into(),
            key: MasterKey::from_bytes([11u8; 32]),
            config: GatewayConfig {
                active_plugins: vec!["provider-broken".into()],
                router: RouterConfig::from_legacy_value(&json!({
                    "default_route": "broken-pro",
                    "routes": [{
                        "name": "broken-pro",
                        "candidates": [{"plugin": "provider-broken", "provider": "broken", "model": "broken-pro"}]
                    }],
                    "aliases": {"fast": "broken-pro"}
                })),
                ..Default::default()
            },
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard: crash_guard,
            safe_mode: false,
        })
        .expect("shared");
        shared.provider_models.record_result(
            crate::gateway::provider_models::ProviderMeta {
                plugin_id: "provider-broken",
                provider_id: "broken",
                label: "Broken",
                pool: "broken",
                protocols: &["openai".into()],
            },
            Ok(vec![ProviderModelItem {
                id: "broken-pro".into(),
                name: "Broken Pro".into(),
                protocols: vec!["openai".into()],
                ..Default::default()
            }]),
            5,
            1_700_000_000,
        );

        shared.refresh_plugins().await.expect("initial scan");
        let sha = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "provider-broken")
            .and_then(|p| p.sha256)
            .expect("sha");
        // Enable & confirm -> fails Wasm load (PluginState::Failed) while remaining enabled.
        shared
            .confirm_plugin("provider-broken", &sha)
            .await
            .expect("confirm");
        shared
            .set_enabled("provider-broken", true)
            .await
            .expect("enable");
        let info = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "provider-broken")
            .expect("info");
        assert!(info.enabled);
        assert!(
            matches!(info.state, PluginState::Failed { .. }),
            "expected Failed, got {:?}",
            info.state
        );
        let cfg = shared.config();
        assert_eq!(cfg.router.default_route.as_deref(), Some("broken-pro"));
        assert_eq!(cfg.router.routes.len(), 1);
        assert_eq!(
            cfg.router.aliases.get("fast").map(String::as_str),
            Some("broken-pro")
        );
        assert!(
            shared
                .provider_models
                .snapshot(1_700_000_001)
                .providers
                .iter()
                .any(|p| p.plugin_id == "provider-broken"),
            "enabled Failed provider must keep its cached models on disk for rollback recovery"
        );
    }
}
