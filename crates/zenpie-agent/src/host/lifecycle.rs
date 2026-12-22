use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{Value, json};
use zenpie_decl::{AgentLaunchSpec, SyncPlan};
use zenpie_host::bus::CallContext;
use zenpie_host::discovery::{self, InstallState};
use zenpie_host::wasm::{FsLocalProbe, LocalProbe};
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, Manifest, PluginKind, ScanIndex, Slot, digest_dir,
    digest_dir_cached, gate, read_plugin_icon_svg, scan_root,
};

use crate::sync::shell_wrapper::{
    apply_launcher_op, load_launchers_file, rollback_launcher_record,
};
use crate::sync::{KeychainRecord, Preview, ShellWrapperPlanRequest, SkillRefTable};

use super::{
    ACTIVE_FILE, AgentSyncRecord, HostError, LEDGER_FILE, LocalHost, LocalPlugin, LocalState,
    Record, host_version, io, lock,
};

impl LocalHost {
    pub fn agent_ids(&self) -> Vec<String> {
        lock(&self.records)
            .values()
            .filter(|r| r.state == LocalState::Active)
            .filter_map(|r| r.candidate.as_ref())
            .flat_map(|c| &c.manifest.modules)
            .filter(|m| m.slot == Slot::Agent)
            .map(|m| m.name.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn detected_agent_ids(&self) -> Vec<String> {
        let records = lock(&self.records);
        let detections = lock(&self.agent_detections);
        records
            .iter()
            .filter(|(id, r)| {
                r.state == LocalState::Active
                    && detections.get(*id).is_some_and(|(detected, _)| *detected)
            })
            .filter_map(|(_, r)| r.candidate.as_ref())
            .flat_map(|c| &c.manifest.modules)
            .filter(|m| m.slot == Slot::Agent)
            .map(|m| m.name.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn probe_manifest_binary(probe: &FsLocalProbe, manifest: &Manifest) -> (bool, Option<String>) {
        for binary in &manifest.capabilities.probe_binaries {
            if let Ok(Some(val)) = probe.probe_binary(&manifest.capabilities, binary) {
                let path = val
                    .get("path")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                return (true, path);
            }
        }
        (false, None)
    }

    fn compute_agent_detections(
        probe: &FsLocalProbe,
        records: &BTreeMap<String, Record>,
    ) -> BTreeMap<String, (bool, Option<String>)> {
        let mut out = BTreeMap::new();
        for (id, rec) in records {
            let Some(manifest) = rec
                .candidate
                .as_ref()
                .map(|c| &c.manifest)
                .or(rec.rejected_manifest.as_ref())
            else {
                continue;
            };
            if manifest.modules.iter().any(|m| m.slot == Slot::Agent) {
                out.insert(id.clone(), Self::probe_manifest_binary(probe, manifest));
            }
        }
        out
    }

    pub fn detect_agents(&self) -> BTreeMap<String, (bool, Option<String>)> {
        lock(&self.agent_detections).clone()
    }

    pub fn detect_agent_binary(&self, id: &str) -> (bool, Option<String>) {
        lock(&self.agent_detections)
            .get(id)
            .cloned()
            .unwrap_or((false, None))
    }

    pub fn redetect_agents(&self) -> BTreeMap<String, (bool, Option<String>)> {
        let manifests: Vec<(String, Manifest)> = lock(&self.records)
            .iter()
            .filter_map(|(id, rec)| {
                let manifest = rec
                    .candidate
                    .as_ref()
                    .map(|c| &c.manifest)
                    .or(rec.rejected_manifest.as_ref())?;
                manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == Slot::Agent)
                    .then(|| (id.clone(), manifest.clone()))
            })
            .collect();
        let mut out = BTreeMap::new();
        for (id, manifest) in manifests {
            out.insert(id, Self::probe_manifest_binary(&self.probe, &manifest));
        }
        *lock(&self.agent_detections) = out.clone();
        out
    }

    pub async fn refresh(&self) -> Result<(), HostError> {
        let _serial = self.refresh_lock.lock().await;
        let scan = scan_root(&self.plugins_dir(), &HostPolicy::default());
        let scan_index_path = self.dirs.scan_index_path();
        let mut scan_index = ScanIndex::load(&scan_index_path);
        let mut scan_index_dirty = false;
        let mut seen_ids = BTreeSet::new();
        let mut records: BTreeMap<String, Record> = BTreeMap::new();
        let mut dirs: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut candidates = Vec::new();
        for dir in scan.plugins {
            seen_ids.insert(dir.manifest.id.clone());
            let local = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if !local {
                continue;
            }
            let id = dir.manifest.id.clone();
            let icon_svg = read_plugin_icon_svg(&dir.path, &dir.manifest);
            let install_state = InstallState::load(&self.data_dir, &id);
            let pinned = install_state.as_ref().is_some_and(|s| s.pinned);
            let can_rollback = self.has_rollback(&id);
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
                                .get(&id)
                                .filter(|trusted| trusted.sha256 == sha256)
                                .map(|trusted| trusted.source.clone())
                        })
                        .unwrap_or_else(|| dir.manifest.repository.clone());
                    let c = Candidate {
                        manifest: dir.manifest,
                        sha256,
                        source,
                    };
                    candidates.push(c.clone());
                    dirs.insert(id.clone(), dir.path.clone());
                    records.insert(
                        id,
                        Record {
                            candidate: Some(c),
                            rejected_manifest: None,
                            rejected_source: None,
                            dir: dir.path,
                            state: LocalState::Inactive,
                            icon_svg,
                            pinned,
                            can_rollback,
                        },
                    );
                }
                Err(e) => {
                    let source = install_state
                        .map(|s| s.source_label())
                        .unwrap_or_else(|| dir.manifest.repository.clone());
                    records.insert(
                        id,
                        Record {
                            candidate: None,
                            rejected_manifest: Some(dir.manifest),
                            rejected_source: Some(source),
                            dir: dir.path,
                            state: LocalState::Rejected {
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
        for (dir, err) in scan.incompatible {
            if records.contains_key(&dir.manifest.id) {
                continue;
            }
            let local = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if !local {
                continue;
            }
            let id = dir.manifest.id.clone();
            let icon_svg = read_plugin_icon_svg(&dir.path, &dir.manifest);
            let install_state = InstallState::load(&self.data_dir, &id);
            let pinned = install_state.as_ref().is_some_and(|s| s.pinned);
            let can_rollback = self.has_rollback(&id);
            let source = install_state
                .map(|s| s.source_label())
                .unwrap_or_else(|| dir.manifest.repository.clone());
            records.insert(
                id,
                Record {
                    candidate: None,
                    rejected_manifest: Some(dir.manifest),
                    rejected_source: Some(source),
                    dir: dir.path,
                    state: LocalState::Rejected {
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
        let active = lock(&self.active).clone();
        let report = gate(&candidates, &active, &lock(&self.ledger), host_version());
        let loaded: BTreeMap<String, String> = self
            .loader
            .loaded()
            .into_iter()
            .map(|l| (l.id, l.sha256))
            .collect();
        let mut keep = BTreeSet::new();
        for (id, rec) in &mut records {
            let Some(c) = rec.candidate.as_ref() else {
                continue;
            };
            rec.state = match report.outcome(id) {
                Some(GateOutcome::Ready) if c.manifest.kind == PluginKind::Declarative => {
                    LocalState::Active
                }
                Some(GateOutcome::Ready) => {
                    let dir = &dirs[id];
                    let result = match loaded.get(id) {
                        Some(sha) if *sha == c.sha256 => Ok(()),
                        Some(_) => self.loader.reload(dir, c).await.map(|_| ()),
                        None => self.loader.activate(dir, c).await.map(|_| ()),
                    };
                    match result {
                        Ok(()) => {
                            keep.insert(id.clone());
                            LocalState::Active
                        }
                        Err(e) => LocalState::Failed {
                            reason: e.to_string(),
                        },
                    }
                }
                Some(GateOutcome::PendingConfirmation(reasons)) => {
                    LocalState::PendingConfirmation {
                        reasons: reasons.iter().map(|r| format!("{r:?}")).collect(),
                    }
                }
                Some(GateOutcome::Rejected(r)) => LocalState::Rejected {
                    reason: format!("{r:?}"),
                },
                _ => LocalState::Inactive,
            };
        }
        for id in loaded.keys() {
            if !keep.contains(id) {
                self.loader.deactivate(id).await;
            }
        }
        let detections = Self::compute_agent_detections(&self.probe, &records);
        *lock(&self.records) = records;
        *lock(&self.agent_detections) = detections;
        self.settings.set_active_skills(self.skills_hub());
        Ok(())
    }

    pub fn plugins(&self) -> Vec<LocalPlugin> {
        let active = lock(&self.active).clone();
        lock(&self.records)
            .iter()
            .map(|(id, r)| {
                let m = r
                    .candidate
                    .as_ref()
                    .map(|c| &c.manifest)
                    .or(r.rejected_manifest.as_ref());
                let kind = m.map(|m| m.kind.as_str()).unwrap_or_default().to_string();
                LocalPlugin {
                    id: id.clone(),
                    name: m.map(|m| m.name.clone()).unwrap_or_else(|| id.clone()),
                    description: m.map(|m| m.description.clone()).unwrap_or_default(),
                    version: m.map(|m| m.version.clone()).unwrap_or_default(),
                    kind,
                    slots: m
                        .map(|m| {
                            m.modules
                                .iter()
                                .map(|x| x.slot.as_str().to_string())
                                .collect()
                        })
                        .unwrap_or_default(),
                    sha256: r.candidate.as_ref().map(|c| c.sha256.clone()),
                    source: r
                        .candidate
                        .as_ref()
                        .map(|c| c.source.clone())
                        .or_else(|| r.rejected_source.clone())
                        .unwrap_or_default(),
                    enabled: active.contains(id),
                    pinned: r.pinned,
                    can_rollback: r.can_rollback,
                    ui_label: m
                        .and_then(|m| m.ui.as_ref())
                        .and_then(|u| u.label.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    agent_paths: m
                        .map(|m| m.capabilities.agent_paths.clone())
                        .unwrap_or_default(),
                    capabilities: m
                        .map(|m| zenpie_x::json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                    icon_svg: r.icon_svg.clone(),
                    state: r.state.clone(),
                }
            })
            .collect()
    }

    pub fn has_rollback(&self, id: &str) -> bool {
        if discovery::check_plugin_id(id).is_err() {
            return false;
        }
        let root = self.plugins_dir().join(".rollback").join(id);
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().is_dir() && e.path().join("plugin.toml").is_file())
    }

    pub async fn switch_exclusive(&self, slot: &str, activate_id: &str) -> Result<(), HostError> {
        let target_slot = Slot::parse(slot)
            .ok_or_else(|| HostError::InvalidPlan(format!("未知槽位 `{slot}`")))?;
        if target_slot.runs_in_gateway() {
            return Err(HostError::InvalidPlan(format!(
                "槽位 `{slot}` 由 zenpie 网关托管"
            )));
        }
        let same_slot: Vec<String> = {
            let records = lock(&self.records);
            let Some(target) = records.get(activate_id) else {
                return Err(HostError::NotFound(activate_id.to_string()));
            };
            let ok = target
                .candidate
                .as_ref()
                .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == target_slot));
            if !ok {
                return Err(HostError::InvalidPlan(format!(
                    "插件 {activate_id} 未声明 `{slot}` 槽位"
                )));
            }
            records
                .iter()
                .filter(|(id, r)| {
                    id.as_str() != activate_id
                        && r.candidate.as_ref().is_some_and(|c| {
                            c.manifest.modules.iter().any(|m| m.slot == target_slot)
                        })
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let bytes = {
            let mut active = lock(&self.active);
            for old in same_slot {
                active.remove(&old);
            }
            active.insert(activate_id.to_string());
            zenpie_x::json::to_vec_pretty(&*active).map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)?;
        self.refresh().await?;
        self.bump_local_plugins_rev();
        Ok(())
    }

    pub async fn reload_plugin(&self, id: &str) -> Result<(), HostError> {
        let (dir, candidate, state) = {
            let records = lock(&self.records);
            let rec = records
                .get(id)
                .ok_or_else(|| HostError::NotFound(id.to_string()))?;
            (rec.dir.clone(), rec.candidate.clone(), rec.state.clone())
        };
        let c = candidate.ok_or_else(|| HostError::NotFound(id.to_string()))?;
        if c.manifest.kind == PluginKind::Wasm && state == LocalState::Active {
            self.loader
                .reload(&dir, &c)
                .await
                .map_err(|e| HostError::Plugin(e.to_string()))?;
        }
        self.refresh().await?;
        self.bump_local_plugins_rev();
        Ok(())
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), HostError> {
        if !lock(&self.records).contains_key(id) {
            return Err(HostError::NotFound(id.to_string()));
        }
        let bytes = {
            let mut active = lock(&self.active);
            if enabled {
                active.insert(id.to_string());
            } else {
                active.remove(id);
            }
            zenpie_x::json::to_vec_pretty(&*active).map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)?;
        self.refresh().await?;
        self.bump_local_plugins_rev();
        Ok(())
    }

    pub async fn confirm(&self, id: &str, expected_sha256: &str) -> Result<(), HostError> {
        let (dir, mut candidate) = {
            let records = lock(&self.records);
            let rec = records
                .get(id)
                .ok_or_else(|| HostError::NotFound(id.to_string()))?;
            let c = rec
                .candidate
                .clone()
                .ok_or_else(|| HostError::NotFound(id.to_string()))?;
            (rec.dir.clone(), c)
        };
        let verified = digest_dir(&dir, &candidate.manifest).map_err(io)?;
        candidate.sha256 = verified;
        if candidate.sha256 != expected_sha256 {
            return Err(HostError::ConfirmMismatch);
        }
        let text = {
            let mut ledger = lock(&self.ledger);
            ledger.confirm(&candidate);
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), text.as_bytes())
            .map_err(io)?;
        self.refresh().await?;
        InstallState::clear_auto_update_suppression(&self.data_dir, id);
        self.bump_local_plugins_rev();
        Ok(())
    }

    fn ensure_active_agent(&self, id: &str) -> Result<(), HostError> {
        let records = lock(&self.records);
        let rec = records
            .get(id)
            .ok_or_else(|| HostError::NotFound(id.to_string()))?;
        if !rec
            .candidate
            .as_ref()
            .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Agent))
        {
            return Err(HostError::NotFound(id.to_string()));
        }
        if rec.state != LocalState::Active {
            return Err(HostError::NotReady {
                id: id.to_string(),
                state: format!("{:?}", rec.state),
            });
        }
        Ok(())
    }

    fn active_agent(&self, id: &str) -> Result<Candidate, HostError> {
        self.ensure_active_agent(id)?;
        lock(&self.records)
            .get(id)
            .and_then(|rec| rec.candidate.clone())
            .ok_or_else(|| HostError::NotFound(id.to_string()))
    }

    pub async fn call_agent(
        &self,
        id: &str,
        function: &str,
        args: Value,
    ) -> Result<Value, HostError> {
        self.ensure_active_agent(id)?;
        let plugin = self
            .loader
            .plugin(id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = zenpie_x::json::to_vec(&args).map_err(io)?;
        plugin
            .call(&CallContext::host(), "agent", function, bytes)
            .await
            .map_err(|e| HostError::Plugin(e.into_plugin_error().to_string()))?
            .into_result()
            .map_err(|e| HostError::Plugin(e.to_string()))
    }

    async fn plan(
        &self,
        id: &str,
        function: &str,
        agent_id: &str,
        input: Value,
        refs: Option<&SkillRefTable>,
    ) -> Result<Preview, HostError> {
        let candidate = self.active_agent(id)?;
        let gateway = input
            .pointer("/gateway/base_url")
            .and_then(Value::as_str)
            .map(str::to_string);
        let out = self
            .call_agent(id, function, json!({"agent-id": agent_id, "input": input}))
            .await?;
        let mut plan: SyncPlan =
            zenpie_x::json::from_value(out).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        if plan.agent != id {
            return Err(HostError::InvalidPlan(format!(
                "计划声明的所有者 {} 与插件 {id} 不一致",
                plan.agent
            )));
        }
        if let Some(table) = refs {
            table.hydrate_plan(&mut plan);
        }
        let mut preview = self
            .executor
            .preview(&plan, &candidate.manifest.capabilities)?;
        let recorded = lock(&self.sync_state)
            .agents
            .get(id)
            .map(|rec| rec.keychain.clone())
            .unwrap_or_default();
        self.executor.reconcile_keychain(
            &mut preview,
            &recorded,
            gateway.as_deref(),
            function == "plan-unsync",
        );
        self.plan_agent_shell_wrapper(
            &mut preview,
            id,
            agent_id,
            function,
            &input,
            &candidate,
            gateway.as_deref(),
        )
        .await?;
        Ok(preview)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Internal helper wiring LocalHost::plan inputs directly into SyncExecutor::plan_shell_wrapper"
    )]
    async fn plan_agent_shell_wrapper(
        &self,
        preview: &mut Preview,
        plugin_id: &str,
        agent_id: &str,
        function: &str,
        input: &Value,
        candidate: &Candidate,
        gateway: Option<&str>,
    ) -> Result<(), HostError> {
        let caps = &candidate.manifest.capabilities;
        let existing_launchers = load_launchers_file(&self.dirs.agent_launchers_path());
        let has_existing_launcher = existing_launchers.find_case_insensitive(agent_id).is_some()
            || existing_launchers
                .launchers
                .values()
                .any(|e| e.plugin_id == plugin_id);
        let enable = function != "plan-unsync"
            && input
                .get("sync_models")
                .and_then(Value::as_bool)
                .unwrap_or(true);

        let meta = if caps.shell_wrapper {
            self.call_agent(plugin_id, "list-agents", json!({}))
                .await
                .ok()
                .and_then(|v| parse_list_agents_launch_meta(&v, agent_id))
        } else {
            None
        };

        let want_enable =
            enable && caps.shell_wrapper && meta.as_ref().and_then(|m| m.launch.as_ref()).is_some();

        if want_enable {
            let meta = meta.expect("checked above");
            let spec = meta.launch.expect("checked above");
            let binary = meta
                .binary
                .or_else(|| caps.probe_binaries.first().cloned())
                .unwrap_or_else(|| agent_id.to_string());
            let mut probe_paths = meta.probe_paths;
            if probe_paths.is_empty()
                && let (_, Some(detected_path)) = self.detect_agent_binary(plugin_id)
                && !detected_path.trim().is_empty()
            {
                probe_paths.push(detected_path);
            }
            let agent_key_id = meta.agent_key_id.unwrap_or_else(|| agent_id.to_string());
            self.executor.plan_shell_wrapper(
                preview,
                caps,
                ShellWrapperPlanRequest {
                    plugin_id,
                    agent_id,
                    binary: &binary,
                    probe_paths: &probe_paths,
                    agent_key_id: &agent_key_id,
                    gateway_url: gateway,
                    spec: Some(&spec),
                    enable: true,
                },
                &existing_launchers,
            )?;
        } else {
            let target_agent_id = existing_launchers
                .launchers
                .values()
                .find(|e| e.plugin_id == plugin_id)
                .map(|e| e.agent_id.clone())
                .unwrap_or_else(|| agent_id.to_string());
            let has_installed_shell_block =
                self.executor.probe_home_dir().ok().is_some_and(|home| {
                    let status = crate::sync::shell_wrapper::inspect_shell_wrapper(
                        &home,
                        &self.dirs.agent_launchers_path(),
                        &target_agent_id,
                        caps.shell_wrapper,
                        Vec::new(),
                    );
                    !status.installed_profiles.is_empty() || !status.drifted_profiles.is_empty()
                });
            if has_existing_launcher || has_installed_shell_block || caps.shell_wrapper {
                self.executor.plan_shell_wrapper(
                    preview,
                    caps,
                    ShellWrapperPlanRequest {
                        plugin_id,
                        agent_id: &target_agent_id,
                        binary: "",
                        probe_paths: &[],
                        agent_key_id: "",
                        gateway_url: None,
                        spec: None,
                        enable: false,
                    },
                    &existing_launchers,
                )?;
            }
        }
        Ok(())
    }

    pub async fn plan_sync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-sync", agent_id, input, None).await
    }

    pub async fn plan_sync_with_refs(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
        refs: &SkillRefTable,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-sync", agent_id, input, Some(refs))
            .await
    }

    pub async fn plan_unsync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-unsync", agent_id, input, None).await
    }

    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, HostError> {
        let snap_id = self.executor.apply(preview, confirmed_digest)?;
        let launcher_rollback = if let Some(op) = &preview.launcher {
            match apply_launcher_op(&self.dirs.agent_launchers_path(), op) {
                Ok(rb) => Some(rb),
                Err(err) => {
                    let _ = self.executor.rollback(&snap_id);
                    return Err(HostError::from(err));
                }
            }
        } else {
            None
        };
        let bytes = {
            let mut state = lock(&self.sync_state);
            let prev = state.agents.get(&preview.agent);
            let mut managed_files_sha256 = prev
                .map(|prev| prev.managed_files_sha256.clone())
                .unwrap_or_default();
            let mut keychain = prev.map(|prev| prev.keychain.clone()).unwrap_or_default();
            for change in &preview.keychain {
                keychain.retain(|r| r.service != change.service || r.account != change.account);
                keychain.extend(KeychainRecord::written(change));
            }
            for ch in &preview.changes {
                match ch.effective_after_sha256() {
                    Some(hash) => {
                        managed_files_sha256.insert(ch.path.clone(), hash);
                    }
                    None => {
                        managed_files_sha256.remove(&ch.path);
                    }
                }
            }
            let rec = AgentSyncRecord {
                last_snapshot_id: snap_id.clone(),
                last_synced_at: zenpie_x::now_unix_secs(),
                managed_files_sha256,
                drift_detected: false,
                keychain,
                launcher_rollback,
                applied_fields: prev
                    .map(|prev| prev.applied_fields.clone())
                    .unwrap_or_default(),
            };
            state.agents.insert(preview.agent.clone(), rec);
            zenpie_x::json::to_vec_pretty(&*state).map_err(io)?
        };
        let _ = zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes);
        Ok(snap_id)
    }

    pub fn record_applied_fields(
        &self,
        plugin_id: &str,
        fields: &BTreeMap<String, Option<String>>,
    ) -> Result<(), HostError> {
        if fields.is_empty() {
            return Ok(());
        }
        let bytes = {
            let mut state = lock(&self.sync_state);
            let Some(rec) = state.agents.get_mut(plugin_id) else {
                return Ok(());
            };
            for (key, value) in fields {
                match value {
                    Some(value) => {
                        rec.applied_fields.insert(key.clone(), value.clone());
                    }
                    None => {
                        rec.applied_fields.remove(key);
                    }
                }
            }
            zenpie_x::json::to_vec_pretty(&*state).map_err(io)?
        };
        zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes).map_err(io)?;
        Ok(())
    }

    pub fn clear_applied_fields(&self, plugin_id: &str) -> Result<(), HostError> {
        let bytes = {
            let mut state = lock(&self.sync_state);
            let Some(rec) = state.agents.get_mut(plugin_id) else {
                return Ok(());
            };
            if rec.applied_fields.is_empty() {
                return Ok(());
            }
            rec.applied_fields.clear();
            zenpie_x::json::to_vec_pretty(&*state).map_err(io)?
        };
        zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes).map_err(io)?;
        Ok(())
    }

    pub fn rollback(&self, snapshot: &str) -> Result<(), HostError> {
        let launcher_rb = {
            let state = lock(&self.sync_state);
            state
                .agents
                .values()
                .find(|rec| rec.last_snapshot_id == snapshot)
                .and_then(|rec| rec.launcher_rollback.clone())
        };
        self.executor.rollback(snapshot)?;
        if let Some(rb) = launcher_rb {
            rollback_launcher_record(&self.dirs.agent_launchers_path(), &rb)?;
        }
        let bytes = {
            let mut state = lock(&self.sync_state);
            state
                .agents
                .retain(|_, rec| rec.last_snapshot_id != snapshot);
            zenpie_x::json::to_vec_pretty(&*state).map_err(io)?
        };
        let _ = zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes);
        Ok(())
    }

    pub fn agent_sync_state(&self, plugin_id: &str) -> Option<AgentSyncRecord> {
        lock(&self.sync_state).agents.get(plugin_id).cloned()
    }

    pub fn agent_sync_states(&self) -> BTreeMap<String, AgentSyncRecord> {
        lock(&self.sync_state).agents.clone()
    }

    pub fn agent_synced_ids(&self) -> BTreeSet<String> {
        lock(&self.sync_state).agents.keys().cloned().collect()
    }
}

struct ParsedListAgentsLaunchMeta {
    launch: Option<AgentLaunchSpec>,
    binary: Option<String>,
    probe_paths: Vec<String>,
    agent_key_id: Option<String>,
}

fn parse_list_agents_launch_meta(
    value: &Value,
    agent_id: &str,
) -> Option<ParsedListAgentsLaunchMeta> {
    let items: Vec<&Value> = if let Some(arr) = value.as_array() {
        arr.iter().collect()
    } else if let Some(arr) = value.get("agents").and_then(Value::as_array) {
        arr.iter().collect()
    } else if value.is_object() {
        vec![value]
    } else {
        return None;
    };

    let matched = items
        .iter()
        .copied()
        .find(|item| {
            item.get("id")
                .or_else(|| item.get("tool"))
                .and_then(Value::as_str)
                .is_some_and(|raw| raw.trim().eq_ignore_ascii_case(agent_id))
        })
        .or_else(|| items.first().copied())?;
    let obj = matched.as_object()?;
    let launch = obj
        .get("launch")
        .filter(|v| !v.is_null())
        .and_then(|v| zenpie_x::json::from_value::<AgentLaunchSpec>(v.clone()).ok());
    let binary = obj
        .get("binary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let probe_paths = obj
        .get("probe_paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let agent_key_id = obj
        .get("auth_delivery")
        .and_then(Value::as_object)
        .and_then(|ad| ad.get("agent_key_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Some(ParsedListAgentsLaunchMeta {
        launch,
        binary,
        probe_paths,
        agent_key_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_install_state_with_matching_sha256_preserves_trusted_source() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
        dirs.ensure().expect("dirs ensure");

        let plugin_id = "agent-test-preserve";
        let plugin_dir = dirs.plugins().join(plugin_id);
        std::fs::create_dir_all(&plugin_dir).expect("mkdir plugin");
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            crate::host::tests::decl_manifest(plugin_id, "agent", "multi"),
        )
        .expect("write plugin.toml");

        let expected_source = format!("https://github.com/example/{plugin_id}@{plugin_id}-v1.0.0");
        InstallState {
            source_id: Some("official".into()),
            repository: format!("https://github.com/example/{plugin_id}"),
            installed_version: "1.0.0".into(),
            installed_tag: Some(format!("{plugin_id}-v1.0.0")),
            package_sha256: None,
            combined_sha256: String::new(),
            pinned: false,
            origin_kind: "registry".into(),
        }
        .save(&dirs.data, plugin_id)
        .expect("save install state");

        let host = LocalHost::open_for_current_user_dirs(dirs.clone()).expect("open host");
        host.refresh().await.expect("initial refresh");
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == plugin_id)
            .and_then(|p| p.sha256)
            .expect("sha256");
        host.confirm(plugin_id, &sha).await.expect("confirm plugin");
        host.set_enabled(plugin_id, true)
            .await
            .expect("enable plugin");

        let state_path = dirs
            .data
            .join("plugin-state")
            .join(format!("{plugin_id}.json"));
        let _ = std::fs::remove_file(&state_path);
        assert!(!state_path.exists());

        host.refresh().await.expect("refresh after state deletion");
        let row = host
            .plugins()
            .into_iter()
            .find(|p| p.id == plugin_id)
            .expect("plugin row");
        assert_eq!(row.state, LocalState::Active);
        assert_eq!(row.source, expected_source);
    }
}
