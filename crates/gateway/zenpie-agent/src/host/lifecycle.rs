use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use zenpie_decl::{AgentLaunchSpec, SyncPlan};
use zenpie_host::bus::CallContext;
use zenpie_host::discovery::{self, InstallState};
use zenpie_host::wasm::{FsLocalProbe, LocalProbe};
use zenpie_host::{
    Candidate, GateOutcome, Manifest, PluginKind, ScanIndex, Slot, digest_dir, digest_dir_cached,
    gate, read_plugin_icon_svg, scan_root,
};
use zenpie_x::json::{Value, json};

use crate::sync::shell_wrapper::{
    apply_launcher_op, load_launchers_file, rollback_launcher_record,
};
use crate::sync::{KeychainRecord, Preview, ShellWrapperPlanRequest, SkillRefTable};

use super::{
    AgentSyncRecord, HostError, LocalHost, LocalPlugin, LocalState, Record, host_version, io, lock,
};

fn collect_agent_module_names(
    records: &HashMap<String, Record>,
    pred: impl Fn(&str, &Record) -> bool,
) -> Vec<String> {
    let mut names: Vec<String> = records
        .iter()
        .filter(|(id, r)| r.state == LocalState::Active && pred(id, r))
        .filter_map(|(_, r)| r.candidate.as_ref())
        .flat_map(|c| &c.manifest.modules)
        .filter(|m| m.slot == Slot::Agent)
        .map(|m| m.name.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn rejected_record(
    dir: PathBuf,
    manifest: Manifest,
    source: String,
    reason: String,
    icon_svg: Option<String>,
    pinned: bool,
    can_rollback: bool,
) -> Record {
    Record {
        candidate: None,
        rejected_manifest: Some(manifest),
        rejected_source: Some(source),
        dir,
        state: LocalState::Rejected { reason },
        icon_svg,
        pinned,
        can_rollback,
    }
}

impl LocalHost {
    pub fn detected_agent_ids(&self) -> Vec<String> {
        let records = lock(&self.records);
        let detections = lock(&self.agent_detections);
        collect_agent_module_names(&records, |id, _| {
            detections.get(id).is_some_and(|(detected, _)| *detected)
        })
    }

    fn probe_agent(
        probe: &FsLocalProbe,
        manifest: &Manifest,
        probe_paths: &[String],
    ) -> (bool, Option<String>) {
        for binary in &manifest.capabilities.probe_binaries {
            if let Ok(Some(val)) = probe.probe_binary(&manifest.capabilities, binary) {
                let path = val
                    .get("path")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                return (true, path);
            }
        }
        if let Some(path) = probe.probe_path_candidates(probe_paths) {
            return (true, Some(path.display().to_string()));
        }
        (false, None)
    }

    async fn resolve_agent_probe_paths(
        &self,
        records: &HashMap<String, Record>,
    ) -> HashMap<String, Vec<String>> {
        let mut out = HashMap::new();
        for (id, rec) in records {
            let Some(manifest) = rec
                .candidate
                .as_ref()
                .map(|c| &c.manifest)
                .or(rec.rejected_manifest.as_ref())
            else {
                continue;
            };
            if !manifest.modules.iter().any(|m| m.slot == Slot::Agent) {
                continue;
            }
            let paths = if let Some(spec_paths) = read_declarative_probe_paths(&rec.dir) {
                spec_paths
            } else if rec.state == LocalState::Active {
                self.loader
                    .call_cached_metadata(id, &CallContext::host(), "agent", "list-agents", b"{}")
                    .await
                    .ok()
                    .map(|val| parse_list_agents_probe_paths(&val))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if !paths.is_empty() {
                out.insert(id.clone(), paths);
            }
        }
        out
    }

    fn compute_agent_detections(
        probe: &FsLocalProbe,
        records: &HashMap<String, Record>,
        probe_paths_map: &HashMap<String, Vec<String>>,
    ) -> HashMap<String, (bool, Option<String>)> {
        let mut out = HashMap::new();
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
                let paths = probe_paths_map
                    .get(id)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                out.insert(id.clone(), Self::probe_agent(probe, manifest, paths));
            }
        }
        out
    }

    pub fn detect_agent_binary(&self, id: &str) -> (bool, Option<String>) {
        lock(&self.agent_detections)
            .get(id)
            .cloned()
            .unwrap_or((false, None))
    }

    pub fn redetect_agents(&self) -> HashMap<String, (bool, Option<String>)> {
        self.probe.invalidate_cache();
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
        let probe_paths_map = lock(&self.agent_probe_paths).clone();
        let mut out = HashMap::new();
        for (id, manifest) in manifests {
            let paths = probe_paths_map
                .get(&id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            out.insert(id, Self::probe_agent(&self.probe, &manifest, paths));
        }
        *lock(&self.agent_detections) = out.clone();
        out
    }

    pub async fn refresh(&self) -> Result<(), HostError> {
        let _serial = self.refresh_lock.lock().await;
        let scan = scan_root(&self.plugins_dir(), &self.host_policy);
        let scan_index_path = self.dirs.scan_index_path();
        let mut scan_index = ScanIndex::load(&scan_index_path);
        let mut scan_index_dirty = false;
        let mut seen_ids = BTreeSet::new();
        let mut records: HashMap<String, Record> = HashMap::new();
        let mut dirs: HashMap<String, PathBuf> = HashMap::new();
        let mut candidates = Vec::new();
        let meta_for = |path: &PathBuf, manifest: &Manifest| {
            let id = &manifest.id;
            let icon_svg = read_plugin_icon_svg(path, manifest);
            let install_state = InstallState::load(&self.data_dir, id);
            let pinned = install_state.as_ref().is_some_and(|s| s.pinned);
            let can_rollback = self.has_rollback(id);
            (icon_svg, install_state, pinned, can_rollback)
        };
        for dir in scan.plugins {
            seen_ids.insert(dir.manifest.id.clone());
            if !dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway())
            {
                continue;
            }
            let id = dir.manifest.id.clone();
            let (icon_svg, install_state, pinned, can_rollback) =
                meta_for(&dir.path, &dir.manifest);
            match digest_dir_cached(&dir.path, &dir.manifest, &mut scan_index, false) {
                Ok((sha256, hit)) => {
                    scan_index_dirty |= !hit;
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
                        rejected_record(
                            dir.path,
                            dir.manifest,
                            source,
                            e.to_string(),
                            icon_svg,
                            pinned,
                            can_rollback,
                        ),
                    );
                }
            }
        }
        for (dir, err) in scan.incompatible {
            if records.contains_key(&dir.manifest.id)
                || !dir
                    .manifest
                    .modules
                    .iter()
                    .any(|m| !m.slot.runs_in_gateway())
            {
                continue;
            }
            let id = dir.manifest.id.clone();
            let (icon_svg, install_state, pinned, can_rollback) =
                meta_for(&dir.path, &dir.manifest);
            let source = install_state
                .map(|s| s.source_label())
                .unwrap_or_else(|| dir.manifest.repository.clone());
            records.insert(
                id,
                rejected_record(
                    dir.path,
                    dir.manifest,
                    source,
                    err.to_string(),
                    icon_svg,
                    pinned,
                    can_rollback,
                ),
            );
        }
        let before_entries = scan_index.entries.len();
        scan_index.retain_plugins(&seen_ids);
        if scan_index_dirty || scan_index.entries.len() != before_entries {
            let _ = scan_index.save(&scan_index_path);
        }
        let active = lock(&self.active).clone();
        let report = gate(&candidates, &active, &lock(&self.ledger), host_version());
        let loaded: HashMap<String, String> = self
            .loader
            .loaded()
            .into_iter()
            .map(|l| (l.id, l.sha256))
            .collect();
        let mut keep = HashSet::new();
        let mut record_ids: Vec<String> = records.keys().cloned().collect();
        record_ids.sort();
        for id in record_ids {
            let Some(rec) = records.get_mut(&id) else {
                continue;
            };
            let Some(c) = rec.candidate.as_ref() else {
                continue;
            };
            rec.state = match report.outcome(&id) {
                Some(GateOutcome::Ready) if c.manifest.kind == PluginKind::Declarative => {
                    LocalState::Active
                }
                Some(GateOutcome::Ready) => {
                    let dir = &dirs[&id];
                    let result = match loaded.get(&id) {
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
        let mut loaded_ids: Vec<&String> = loaded.keys().collect();
        loaded_ids.sort();
        for id in loaded_ids {
            if !keep.contains(id) {
                self.loader.deactivate(id).await;
            }
        }
        let agent_probe_paths = self.resolve_agent_probe_paths(&records).await;
        let detections = Self::compute_agent_detections(&self.probe, &records, &agent_probe_paths);
        *lock(&self.records) = records;
        *lock(&self.agent_probe_paths) = agent_probe_paths;
        *lock(&self.agent_detections) = detections;
        self.settings.set_active_skills(self.skills_hub());
        Ok(())
    }

    pub fn plugins(&self) -> Vec<LocalPlugin> {
        let active = lock(&self.active).clone();
        let mut out: Vec<LocalPlugin> = lock(&self.records)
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
            .collect();
        zenpie_x::sort::sort_by(&mut out, |a, b| a.id.cmp(&b.id));
        out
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

    pub(super) async fn finish_mutation(
        &self,
        clear_id: Option<&str>,
        _bump_rev: bool,
    ) -> Result<(), HostError> {
        self.refresh().await?;
        if let Some(id) = clear_id {
            InstallState::clear_auto_update_suppression(&self.data_dir, id);
        }
        Ok(())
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
            let target = records
                .get(activate_id)
                .ok_or_else(|| HostError::NotFound(activate_id.to_string()))?;
            if !target
                .candidate
                .as_ref()
                .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == target_slot))
            {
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
        self.persist_active(|active| {
            for old in same_slot {
                active.remove(&old);
            }
            active.insert(activate_id.to_string());
            true
        })?;
        self.finish_mutation(None, true).await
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
        self.finish_mutation(None, true).await
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), HostError> {
        if !lock(&self.records).contains_key(id) {
            return Err(HostError::NotFound(id.to_string()));
        }
        self.persist_active(|active| {
            if enabled {
                active.insert(id.to_string());
            } else {
                active.remove(id);
            }
            true
        })?;
        self.finish_mutation(None, true).await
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
        candidate.sha256 = digest_dir(&dir, &candidate.manifest).map_err(io)?;
        if candidate.sha256 != expected_sha256 {
            return Err(HostError::ConfirmMismatch);
        }
        self.persist_ledger(&mut |ledger| {
            ledger.confirm(&candidate);
            true
        })?;
        self.finish_mutation(Some(id), true).await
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
        self.call_plugin_json(id, "agent", function, args).await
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
            enable && caps.shell_wrapper && meta.as_ref().is_some_and(|m| m.launch.is_some());

        let (target_agent_id, binary, probe_paths, agent_key_id, spec) = if want_enable {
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
            (
                agent_id.to_string(),
                binary,
                probe_paths,
                agent_key_id,
                Some(spec),
            )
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
            if !(has_existing_launcher || has_installed_shell_block || caps.shell_wrapper) {
                return Ok(());
            }
            (
                target_agent_id,
                String::new(),
                Vec::new(),
                String::new(),
                None,
            )
        };

        self.executor.plan_shell_wrapper(
            preview,
            caps,
            ShellWrapperPlanRequest {
                plugin_id,
                agent_id: &target_agent_id,
                binary: &binary,
                probe_paths: &probe_paths,
                agent_key_id: &agent_key_id,
                gateway_url: if want_enable { gateway } else { None },
                spec: spec.as_ref(),
                enable: want_enable,
            },
            &existing_launchers,
        )?;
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
        let _ = self.persist_sync_state(|state| {
            let prev = state.agents.get(&preview.agent);
            let mut managed_files_sha256 = prev
                .map(|p| p.managed_files_sha256.clone())
                .unwrap_or_default();
            let mut keychain = prev.map(|p| p.keychain.clone()).unwrap_or_default();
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
            let mut applied_fields = prev.map(|p| p.applied_fields.clone()).unwrap_or_default();
            merge_applied_fields(&mut applied_fields, &preview.applied_fields);
            state.agents.insert(
                preview.agent.clone(),
                AgentSyncRecord {
                    last_snapshot_id: snap_id.clone(),
                    last_synced_at: zenpie_x::now_unix_secs(),
                    managed_files_sha256,
                    drift_detected: false,
                    keychain,
                    launcher_rollback,
                    applied_fields,
                },
            );
            true
        });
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
        self.persist_sync_state(|state| {
            let Some(rec) = state.agents.get_mut(plugin_id) else {
                return false;
            };
            merge_applied_fields(&mut rec.applied_fields, fields)
        })
    }

    pub fn clear_applied_fields(&self, plugin_id: &str) -> Result<(), HostError> {
        self.persist_sync_state(|state| {
            let Some(rec) = state.agents.get_mut(plugin_id) else {
                return false;
            };
            if rec.applied_fields.is_empty() {
                return false;
            }
            rec.applied_fields.clear();
            true
        })
    }

    pub fn rollback(&self, snapshot: &str) -> Result<(), HostError> {
        let launcher_rb = lock(&self.sync_state)
            .agents
            .values()
            .find(|rec| rec.last_snapshot_id == snapshot)
            .and_then(|rec| rec.launcher_rollback.clone());
        self.executor.rollback(snapshot)?;
        if let Some(rb) = launcher_rb {
            rollback_launcher_record(&self.dirs.agent_launchers_path(), &rb)?;
        }
        let _ = self.persist_sync_state(|state| {
            state
                .agents
                .retain(|_, rec| rec.last_snapshot_id != snapshot);
            true
        });
        Ok(())
    }

    pub fn agent_sync_state(&self, plugin_id: &str) -> Option<AgentSyncRecord> {
        lock(&self.sync_state).agents.get(plugin_id).cloned()
    }

    pub fn agent_sync_states(&self) -> BTreeMap<String, AgentSyncRecord> {
        lock(&self.sync_state).agents.clone()
    }
}

struct ParsedListAgentsLaunchMeta {
    launch: Option<AgentLaunchSpec>,
    binary: Option<String>,
    probe_paths: Vec<String>,
    agent_key_id: Option<String>,
}

fn read_declarative_probe_paths(dir: &Path) -> Option<Vec<String>> {
    let bytes = std::fs::read(dir.join("assets").join("spec.json")).ok()?;
    let val: Value = zenpie_x::json::from_slice(&bytes).ok()?;
    Some(
        val.get("probe_paths")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

fn parse_list_agents_probe_paths(value: &Value) -> Vec<String> {
    let items: Vec<&Value> = if let Some(arr) = value.as_array() {
        arr.iter().collect()
    } else if let Some(arr) = value.get("agents").and_then(Value::as_array) {
        arr.iter().collect()
    } else if value.is_object() {
        vec![value]
    } else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        for raw in item
            .get("probe_paths")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !out.iter().any(|existing| existing == raw) {
                out.push(raw.to_string());
            }
        }
    }
    out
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
    let opt_str = |map: &zenpie_x::json::Map<String, Value>, key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let launch = obj
        .get("launch")
        .filter(|v| !v.is_null())
        .and_then(|v| zenpie_x::json::from_value::<AgentLaunchSpec>(v.clone()).ok());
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
    Some(ParsedListAgentsLaunchMeta {
        launch,
        binary: opt_str(obj, "binary"),
        probe_paths,
        agent_key_id: obj
            .get("auth_delivery")
            .and_then(Value::as_object)
            .and_then(|ad| opt_str(ad, "agent_key_id")),
    })
}

fn merge_applied_fields(
    dst: &mut BTreeMap<String, String>,
    updates: &BTreeMap<String, Option<String>>,
) -> bool {
    let mut changed = false;
    for (key, value) in updates {
        match value {
            Some(v) => {
                if dst.get(key) != Some(v) {
                    dst.insert(key.clone(), v.clone());
                    changed = true;
                }
            }
            None => {
                if dst.remove(key).is_some() {
                    changed = true;
                }
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{FileChange, Preview};

    fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zenpie-agent-lifecycle-{label}-{}-{}",
            std::process::id(),
            zenpie_x::now_unix_secs()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn apply_persists_record_and_clears_applied_fields() {
        let root = make_temp_dir("applied-fields");
        let data_dir = root.join("data");
        let home_dir = root.join("home");
        let target = home_dir.join(".pi/agent/settings.json");
        std::fs::create_dir_all(target.parent().expect("parent")).expect("create pi dir");

        let probe = FsLocalProbe::new(home_dir.clone());
        let host = LocalHost::open(&data_dir, probe).expect("open host");

        // 1. First apply writes "high" and records applied_fields["reasoning_effort"] = "high".
        let mut p1 = Preview {
            agent: "agent-pi".into(),
            changes: vec![FileChange::inline(
                "~/.pi/agent/settings.json",
                target.clone(),
                None,
                Some(r#"{"defaultThinkingLevel":"high"}"#.into()),
            )],
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
            applied_fields: BTreeMap::from([("reasoning_effort".into(), Some("high".into()))]),
        }
        .with_computed_digest();
        let d1 = p1.digest.clone();
        host.apply(&p1, &d1).expect("apply high");
        assert_eq!(
            host.agent_sync_state("agent-pi")
                .and_then(|r| r.applied_fields.get("reasoning_effort").cloned())
                .as_deref(),
            Some("high")
        );

        // 2. Second apply switches to "medium" and MUST update applied_fields to "medium"
        //    (otherwise switching back to "high" would compute effort_changed = false).
        let p2 = Preview {
            agent: "agent-pi".into(),
            changes: vec![FileChange::inline(
                "~/.pi/agent/settings.json",
                target.clone(),
                Some(r#"{"defaultThinkingLevel":"high"}"#.into()),
                Some(r#"{"defaultThinkingLevel":"medium"}"#.into()),
            )],
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
            applied_fields: BTreeMap::from([("reasoning_effort".into(), Some("medium".into()))]),
        }
        .with_computed_digest();
        let d2 = p2.digest.clone();
        host.apply(&p2, &d2).expect("apply medium");
        assert_eq!(
            host.agent_sync_state("agent-pi")
                .and_then(|r| r.applied_fields.get("reasoning_effort").cloned())
                .as_deref(),
            Some("medium")
        );

        // 3. Reopening the host reads back the updated "medium" from sync_state.json.
        let reloaded =
            LocalHost::open(&data_dir, FsLocalProbe::new(home_dir)).expect("reopen host");
        assert_eq!(
            reloaded
                .agent_sync_state("agent-pi")
                .and_then(|r| r.applied_fields.get("reasoning_effort").cloned())
                .as_deref(),
            Some("medium")
        );

        // 4. record_applied_fields updates even when preview has no file changes.
        p1.applied_fields = BTreeMap::from([("reasoning_effort".into(), Some("high".into()))]);
        reloaded
            .record_applied_fields("agent-pi", &p1.applied_fields)
            .expect("record applied fields");
        assert_eq!(
            reloaded
                .agent_sync_state("agent-pi")
                .and_then(|r| r.applied_fields.get("reasoning_effort").cloned())
                .as_deref(),
            Some("high")
        );

        // 5. clear_applied_fields wipes applied_fields on stop-takeover.
        reloaded
            .clear_applied_fields("agent-pi")
            .expect("clear applied fields");
        assert!(
            reloaded
                .agent_sync_state("agent-pi")
                .expect("record exists")
                .applied_fields
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
