//! 本机插件宿主：加载 `skills` / `agent` 槽位插件，并把它们输出的 `SyncPlan` 交给执行器。
//!
//! ```text
//! <data>/plugins/*  ──scan + digest──▶ Candidate ──gate(本机信任账本)──▶ Loader 上线（lazy）
//!                                                         │
//! plan_sync(id) ──agent::plan-sync──▶ SyncPlan ──归属校验──▶ SyncExecutor::preview ──▶ Preview（原生确认框）
//! ```
//!
//! 与 `zenpied` 共用插件目录，但各管各的：网关跳过含本机槽位的插件，这里只接含本机槽位的插件。
//! 信任账本独立存放（`agent-trust-ledger.toml`），两个进程不会争写同一个文件。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_decl::SyncPlan;
use zenpie_host::bus::{CallContext, SlotBus};
use zenpie_host::discovery::InstallState;
use zenpie_host::loader::Loader;
use zenpie_host::wasm::{DirStorage, FsLocalProbe, HostServices, MemorySettings, WasmRuntime};
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, PluginKind, Slot, TrustLedger, Version, digest_dir, gate,
    scan_root,
};

use crate::sync::{Preview, SyncError, SyncExecutor};

const LEDGER_FILE: &str = "agent-trust-ledger.toml";
const ACTIVE_FILE: &str = "agent-active.json";
const SNAPSHOT_DIR: &str = "agent-snapshots";
const SETTINGS_FILE: &str = "agent-settings.json";

/// 本机宿主错误。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HostError {
    /// 插件不存在或不是本机插件。
    #[error("插件 {0} 不存在或不是本机 agent 插件")]
    NotFound(String),
    /// 插件尚未就绪（未启用、待确认、被拒绝）。
    #[error("插件 {id} 未就绪：{state}")]
    NotReady {
        /// 插件 id。
        id: String,
        /// 当前状态。
        state: String,
    },
    /// 确认的摘要与当前插件不一致。
    #[error("确认的摘要与当前插件不一致，请重新查看")]
    ConfirmMismatch,
    /// 插件调用失败。
    #[error("插件调用失败：{0}")]
    Plugin(String),
    /// 插件返回的计划无效。
    #[error("插件返回的 SyncPlan 无效：{0}")]
    InvalidPlan(String),
    /// 落盘。
    #[error(transparent)]
    Sync(#[from] SyncError),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

fn io(e: impl fmt::Display) -> HostError {
    HostError::Io(e.to_string())
}

/// 本机插件状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LocalState {
    /// 已上线。
    Active,
    /// 未启用。
    Inactive,
    /// 等待用户确认。
    PendingConfirmation {
        /// 原因。
        reasons: Vec<String>,
    },
    /// 被拒绝。
    Rejected {
        /// 原因。
        reason: String,
    },
    /// 加载失败。
    Failed {
        /// 原因。
        reason: String,
    },
}

/// 插件概览。
#[derive(Debug, Clone, Serialize)]
pub struct LocalPlugin {
    /// id。
    pub id: String,
    /// 版本。
    pub version: String,
    /// 槽位。
    pub slots: Vec<String>,
    /// 联合 SHA-256（确认时回传）。
    pub sha256: Option<String>,
    /// 是否启用。
    pub enabled: bool,
    /// 状态。
    #[serde(flatten)]
    pub state: LocalState,
}

struct Record {
    candidate: Option<Candidate>,
    state: LocalState,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_version() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0))
}

/// 本机插件宿主。
pub struct LocalHost {
    data_dir: PathBuf,
    loader: Loader,
    executor: SyncExecutor,
    ledger: Mutex<TrustLedger>,
    active: Mutex<BTreeSet<String>>,
    records: Mutex<BTreeMap<String, Record>>,
    refresh_lock: tokio::sync::Mutex<()>,
    settings: Arc<MemorySettings>,
    saved_settings: Mutex<BTreeMap<String, BTreeMap<String, Value>>>,
}

impl fmt::Debug for LocalHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalHost")
            .field("data_dir", &self.data_dir)
            .field("plugins", &lock(&self.records).keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl LocalHost {
    /// 以当前用户的配置目录启动本机插件宿主。
    pub fn open_for_current_user(data_dir: PathBuf) -> Result<Self, HostError> {
        let home =
            zenpie_x::dirs::home_dir().ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        Self::open(data_dir, FsLocalProbe::for_current_user(home))
    }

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

    /// 打开 `<data>`：插件在 `<data>/plugins`，账本、启用集合与回滚快照也放在 `<data>` 下。
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`（测试传沙箱目录）。
    pub fn open(data_dir: impl Into<PathBuf>, probe: FsLocalProbe) -> Result<Self, HostError> {
        let data_dir = data_dir.into();
        let ledger = match std::fs::read_to_string(data_dir.join(LEDGER_FILE)) {
            Ok(t) => TrustLedger::from_toml(&t).map_err(io)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
            Err(e) => return Err(io(e)),
        };
        let active: BTreeSet<String> = std::fs::read(data_dir.join(ACTIVE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let settings = Arc::new(MemorySettings::default());
        // 能力中心同步过来的本机插件设置：`plugin_id → module_id → JSON`，重启后仍生效
        let saved: BTreeMap<String, BTreeMap<String, Value>> =
            std::fs::read(data_dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
        for (plugin, modules) in &saved {
            for (module, value) in modules {
                settings.set(plugin, module, value.clone());
            }
        }
        let services = HostServices {
            local_probe: Some(Arc::new(probe.clone())),
            settings: Some(Arc::clone(&settings) as Arc<dyn zenpie_host::wasm::SettingsProvider>),
            storage: Some(Arc::new(DirStorage::new(data_dir.join("plugins")))),
            ..HostServices::default()
        };
        let loader = Loader::new(WasmRuntime::default(), Arc::new(SlotBus::new()), services);
        Ok(Self {
            executor: SyncExecutor::new(probe, data_dir.join(SNAPSHOT_DIR)),
            data_dir,
            loader,
            ledger: Mutex::new(ledger),
            active: Mutex::new(active),
            records: Mutex::new(BTreeMap::new()),
            refresh_lock: tokio::sync::Mutex::new(()),
            settings,
            saved_settings: Mutex::new(saved),
        })
    }

    /// 写入插件某个模块的设置（桌面端能力中心同步过来的配置，插件经 `settings` 导入读取）。
    /// 持久化到 `<data>/agent-settings.json` 后立即对插件生效。
    pub fn set_settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        value: Value,
    ) -> Result<(), HostError> {
        zenpie_host::discovery::check_plugin_id(plugin_id)
            .map_err(|e| HostError::NotFound(e.to_string()))?;
        let bytes = {
            let mut saved = lock(&self.saved_settings);
            saved
                .entry(plugin_id.to_string())
                .or_default()
                .insert(module_id.to_string(), value.clone());
            serde_json::to_vec_pretty(&*saved).map_err(io)?
        };
        zenpie_x::atomic_write(&self.data_dir.join(SETTINGS_FILE), &bytes).map_err(io)?;
        self.settings.set(plugin_id, module_id, value);
        Ok(())
    }

    /// 读插件某个模块的设置（未设置时为空对象）。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        use zenpie_host::wasm::SettingsProvider;
        self.settings
            .settings(plugin_id, module_id, None)
            .unwrap_or_else(|_| Value::Object(Default::default()))
    }

    /// 当前上线的 `skills` 独占插件 id。
    pub fn skills_hub(&self) -> Option<String> {
        lock(&self.records).iter().find_map(|(id, r)| {
            let c = r.candidate.as_ref()?;
            (r.state == LocalState::Active
                && c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
            .then(|| id.clone())
        })
    }

    /// 调用 `skills-hub` 接口（`list-index` / `load-skill` / `load-asset`）。
    pub async fn call_skills(&self, function: &str, args: Value) -> Result<Value, HostError> {
        let id = self
            .skills_hub()
            .ok_or_else(|| HostError::NotFound("skills-hub".into()))?;
        let plugin = self
            .loader
            .plugin(&id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = serde_json::to_vec(&args).map_err(io)?;
        plugin
            .call(&CallContext::host(), "skills-hub", function, bytes)
            .await
            .map_err(|e| HostError::Plugin(e.into_plugin_error().to_string()))?
            .into_result()
            .map_err(|e| HostError::Plugin(e.to_string()))
    }

    fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// 落盘执行器（回滚与快照列表）。
    pub fn executor(&self) -> &SyncExecutor {
        &self.executor
    }

    /// Stage 0–2 → 上线：扫描、守门、按启用集合激活 / 重载 / 停用。
    pub async fn refresh(&self) -> Result<(), HostError> {
        let _serial = self.refresh_lock.lock().await;
        let scan = scan_root(&self.plugins_dir(), &HostPolicy::default());
        let mut records: BTreeMap<String, Record> = BTreeMap::new();
        let mut dirs: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut candidates = Vec::new();
        for dir in scan.plugins {
            let local = dir
                .manifest
                .modules
                .iter()
                .any(|m| !m.slot.runs_in_gateway());
            if !local {
                continue;
            }
            let id = dir.manifest.id.clone();
            match digest_dir(&dir.path, &dir.manifest) {
                Ok(sha256) => {
                    let source = InstallState::load(&self.data_dir, &id)
                        .map(|s| s.source_label())
                        .unwrap_or_else(|| dir.manifest.repository.clone());
                    let c = Candidate {
                        manifest: dir.manifest,
                        sha256,
                        source,
                    };
                    candidates.push(c.clone());
                    dirs.insert(id.clone(), dir.path);
                    records.insert(
                        id,
                        Record {
                            candidate: Some(c),
                            state: LocalState::Inactive,
                        },
                    );
                }
                Err(e) => {
                    records.insert(
                        id,
                        Record {
                            candidate: None,
                            state: LocalState::Rejected {
                                reason: e.to_string(),
                            },
                        },
                    );
                }
            }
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
            let Some(c) = rec.candidate.clone() else {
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
                        Some(_) => self.loader.reload(dir, &c).await.map(|_| ()),
                        None => self.loader.activate(dir, &c).await.map(|_| ()),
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
        *lock(&self.records) = records;
        Ok(())
    }

    /// 插件概览。
    pub fn plugins(&self) -> Vec<LocalPlugin> {
        let active = lock(&self.active).clone();
        lock(&self.records)
            .iter()
            .map(|(id, r)| {
                let m = r.candidate.as_ref().map(|c| &c.manifest);
                LocalPlugin {
                    id: id.clone(),
                    version: m.map(|m| m.version.clone()).unwrap_or_default(),
                    slots: m
                        .map(|m| {
                            m.modules
                                .iter()
                                .map(|x| x.slot.as_str().to_string())
                                .collect()
                        })
                        .unwrap_or_default(),
                    sha256: r.candidate.as_ref().map(|c| c.sha256.clone()),
                    enabled: active.contains(id),
                    state: r.state.clone(),
                }
            })
            .collect()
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
        zenpie_x::atomic_write(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)?;
        self.refresh().await
    }

    /// 用户核对过权限与摘要后确认（写入本机信任账本），然后刷新。
    pub async fn confirm(&self, id: &str, expected_sha256: &str) -> Result<(), HostError> {
        let candidate = lock(&self.records)
            .get(id)
            .and_then(|r| r.candidate.clone())
            .ok_or_else(|| HostError::NotFound(id.to_string()))?;
        if candidate.sha256 != expected_sha256 {
            return Err(HostError::ConfirmMismatch);
        }
        let text = {
            let mut ledger = lock(&self.ledger);
            ledger.confirm(&candidate);
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write(&self.data_dir.join(LEDGER_FILE), text.as_bytes()).map_err(io)?;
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
    ) -> Result<Preview, HostError> {
        let candidate = self.active_agent(id)?;
        let out = self
            .call_agent(id, function, json!({"agent-id": agent_id, "input": input}))
            .await?;
        let plan: SyncPlan =
            serde_json::from_value(out).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        // 受管区块按所有者隔离：插件不能冒用别的插件的身份改写它们的区块
        if plan.agent != id {
            return Err(HostError::InvalidPlan(format!(
                "计划声明的所有者 {} 与插件 {id} 不一致",
                plan.agent
            )));
        }
        Ok(self
            .executor
            .preview(&plan, &candidate.manifest.capabilities)?)
    }

    /// `plan-sync` → 预览（不落盘）。
    pub async fn plan_sync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-sync", agent_id, input).await
    }

    /// `plan-unsync` → 预览（不落盘）。
    pub async fn plan_unsync(
        &self,
        id: &str,
        agent_id: &str,
        input: Value,
    ) -> Result<Preview, HostError> {
        self.plan(id, "plan-unsync", agent_id, input).await
    }

    /// 用户确认后落盘，返回快照 id。
    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, HostError> {
        Ok(self.executor.apply(preview, confirmed_digest)?)
    }

    /// 一键回滚。
    pub fn rollback(&self, snapshot: &str) -> Result<(), HostError> {
        Ok(self.executor.rollback(snapshot)?)
    }

    /// 数据目录。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}
