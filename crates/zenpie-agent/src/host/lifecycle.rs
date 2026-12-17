//! 本机插件扫描守门、启用/确认/热重载、Agent 二进制探测与 `SyncPlan` 预览/落盘/回滚。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde_json::{Value, json};
use zenpie_decl::SyncPlan;
use zenpie_host::bus::CallContext;
use zenpie_host::discovery::{self, InstallState};
use zenpie_host::wasm::{FsLocalProbe, LocalProbe};
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, Manifest, PluginKind, ScanIndex, Slot, digest_dir,
    digest_dir_cached, gate, read_plugin_icon_svg, scan_root,
};

use crate::sync::{
    DEFAULT_DIFF_MAX_BYTES, FileChange, KeychainRecord, LoadedFileDiff, Preview, SkillRefTable,
};

use super::{
    ACTIVE_FILE, AgentSyncRecord, HostError, LEDGER_FILE, LocalHost, LocalPlugin, LocalState,
    Record, host_version, io, lock,
};

impl LocalHost {
    /// 当前启用的 Agent 模块名，供能力分配控件选择。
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

    /// 当前已启用且在本机真实检测到可执行二进制的 Agent 模块名。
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

    /// 严格按 `manifest.capabilities.probe_binaries` 执行本机二进制探测（绝不以残留配置文件误判已安装）。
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

    /// 返回所有已装 `agent` 槽位插件缓存的本机二进制探测结果 `plugin_id → (detected, binary_path)`。
    /// 在 [`LocalHost::refresh`] 与 [`LocalHost::redetect_agents`] 时更新，读取零阻塞、零 Wasm 冷启动开销。
    pub fn detect_agents(&self) -> BTreeMap<String, (bool, Option<String>)> {
        lock(&self.agent_detections).clone()
    }

    /// 返回单个 `agent` 插件的本机二进制探测结果 `(detected, binary_path)`。
    pub fn detect_agent_binary(&self, id: &str) -> (bool, Option<String>) {
        lock(&self.agent_detections)
            .get(id)
            .cloned()
            .unwrap_or((false, None))
    }

    /// 立即重新探测所有已装 `agent` 插件声明的本机二进制并刷新缓存（不持锁做文件系统 I/O）。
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

    /// Stage 0–2 → 上线：扫描、守门、按启用集合激活 / 重载 / 停用（接入 L1 `scan-index.json` 快检）。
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
                    // 当 `plugin-state/<id>.json` 缺失（如同步或迁移）但信任账本已信任相同 sha256 时，
                    // 复用已信任来源，避免误报 `PendingConfirmation(SourceChanged)`。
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
        // 保留 ABI / decl 不兼容（如旧版 0.1.0）的本机插件为 Rejected 展示项：
        // `candidate: None` 保证绝不进入 `gate`/`Loader`，同时让桌面端与更新检查能发现并升级至 1.0.x。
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

    /// 插件概览。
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
                        .map(|m| serde_json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
                    icon_svg: r.icon_svg.clone(),
                    state: r.state.clone(),
                }
            })
            .collect()
    }

    /// 插件是否存在本地上一版本回退快照。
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

    /// 原子切换独占本机槽位（如 `skills`）：先停用同槽位旧插件再启用新插件，避免独占冲突。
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
            serde_json::to_vec_pretty(&*active).map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)?;
        self.refresh().await
    }

    /// 热重载本机插件（Wasm 旁路重建新一代并原子切流；未激活或声明式插件执行目录刷新）。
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
        self.refresh().await
    }

    /// 启用 / 停用（持久化后刷新）。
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
            serde_json::to_vec_pretty(&*active).map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)?;
        self.refresh().await
    }

    /// 用户核对过权限与摘要后确认（写入本机信任账本，确认前强制做真字节联合哈希复核），然后刷新。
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
        self.refresh().await
    }

    fn active_agent(&self, id: &str) -> Result<Candidate, HostError> {
        let records = lock(&self.records);
        let rec = records
            .get(id)
            .ok_or_else(|| HostError::NotFound(id.to_string()))?;
        let c = rec
            .candidate
            .clone()
            .filter(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Agent))
            .ok_or_else(|| HostError::NotFound(id.to_string()))?;
        if rec.state != LocalState::Active {
            return Err(HostError::NotReady {
                id: id.to_string(),
                state: format!("{:?}", rec.state),
            });
        }
        Ok(c)
    }

    /// 调用 `agent` 接口的任意函数（`list-agents` / `detect` 等只读探测）。
    pub async fn call_agent(
        &self,
        id: &str,
        function: &str,
        args: Value,
    ) -> Result<Value, HostError> {
        self.active_agent(id)?;
        let plugin = self
            .loader
            .plugin(id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = serde_json::to_vec(&args).map_err(io)?;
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
        // 钥匙串写入只认宿主自己传给插件的网关地址，插件改不了
        let gateway = input
            .pointer("/gateway/base_url")
            .and_then(Value::as_str)
            .map(str::to_string);
        let out = self
            .call_agent(id, function, json!({"agent-id": agent_id, "input": input}))
            .await?;
        let mut plan: SyncPlan =
            serde_json::from_value(out).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        // 受管区块按所有者隔离：插件不能冒用别的插件的身份改写它们的区块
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
        Ok(preview)
    }

    /// `plan-sync` → 预览（不落盘）。
    pub async fn plan_sync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-sync", agent_id, input, None).await
    }

    /// `plan-sync` → 预览（不落盘），并在宿主侧将 `refs` 签发的占位令牌安全还原为 `SyncOp::SyncSkillRef`。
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

    /// `plan-unsync` → 预览（不落盘）。
    pub async fn plan_unsync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-unsync", agent_id, input, None).await
    }

    /// 按需读取预览中某条文件变更的前后文本（供桌面端展开技能文件 Diff 时异步调用）。
    pub fn load_change_diff(&self, change: &FileChange) -> Result<LoadedFileDiff, HostError> {
        self.executor
            .load_file_diff(change, DEFAULT_DIFF_MAX_BYTES)
            .map_err(HostError::from)
    }

    /// 用户确认后落盘，返回快照 id，并原子更新 `state/agent-sync-state.json`（11 规范 §3.2）。
    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, HostError> {
        let snap_id = self.executor.apply(preview, confirmed_digest)?;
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
            };
            state.agents.insert(preview.agent.clone(), rec);
            serde_json::to_vec_pretty(&*state).map_err(io)?
        };
        let _ = zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes);
        Ok(snap_id)
    }

    /// 一键回滚，并同步更新 `state/agent-sync-state.json`。
    pub fn rollback(&self, snapshot: &str) -> Result<(), HostError> {
        self.executor.rollback(snapshot)?;
        let bytes = {
            let mut state = lock(&self.sync_state);
            state
                .agents
                .retain(|_, rec| rec.last_snapshot_id != snapshot);
            serde_json::to_vec_pretty(&*state).map_err(io)?
        };
        let _ = zenpie_x::atomic_write(&self.dirs.agent_sync_state_path(), &bytes);
        Ok(())
    }

    /// 查询指定 Agent 插件持久化保存的最近一次同步快照状态。
    pub fn agent_sync_state(&self, plugin_id: &str) -> Option<AgentSyncRecord> {
        lock(&self.sync_state).agents.get(plugin_id).cloned()
    }

    /// 查询全部 Agent 插件的持久化同步快照状态。
    pub fn agent_sync_states(&self) -> BTreeMap<String, AgentSyncRecord> {
        lock(&self.sync_state).agents.clone()
    }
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

        // Record a tagged registry install state (`<repo>@<tag>` != raw `manifest.repository`),
        // confirm it into the trust ledger, and enable it.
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

        // Simulate sync/migration losing `plugin-state/<id>.json` while trust ledger still matches sha256.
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
