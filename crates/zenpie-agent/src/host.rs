//! 本机插件宿主：加载 `skills` / `agent` 槽位插件，并把它们输出的 `SyncPlan` 交给执行器。
//!
//! ```text
//! <data>/plugins/*  ──scan + digest──▶ Candidate ──gate(本机信任账本)──▶ Loader 上线（lazy）
//!                                                         │
//! plan_sync(id) ──agent::plan-sync──▶ SyncPlan ──归属校验──▶ SyncExecutor::preview ──▶ Preview（原生确认框）
//! ```
//!
//! 与网关共用插件目录，但各管各的：网关跳过含本机槽位的插件，这里只接含本机槽位的插件。
//! 信任账本独立存放（`agent-trust-ledger.toml`），两个进程不会争写同一个文件。

mod discovery_ops;
#[cfg(test)]
mod discovery_tests;
mod lifecycle;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_host::bus::{CallContext, SlotBus};
use zenpie_host::discovery::{self, Staged};
use zenpie_host::loader::Loader;
use zenpie_host::wasm::{
    DirStorage, FsLocalProbe, HostServices, HttpPolicy, HttpTransport, ReqwestTransport,
    SettingsProvider, WasmRuntime,
};
use zenpie_host::{Candidate, HostPolicy, Manifest, Slot, TrustLedger, Version};
use zenpie_x::dirs::Dirs;

use crate::skills_discovery::{self, RepositorySkills, Review, SearchPage};
use crate::skills_external::{
    self, AdoptExternalSkillRequest, AdoptExternalSkillResult, AgentSkillRoot, ExternalSkill,
    ExternalSkillDirs,
};
use crate::skills_library::LocalSettings;
use crate::sync::{KeychainRecord, KeychainStore, SyncError, SyncExecutor, os_keychain};

pub(super) const LEDGER_FILE: &str = "agent-trust-ledger.toml";
pub(super) const ACTIVE_FILE: &str = "agent-active.json";
pub(super) const SNAPSHOT_DIR: &str = "agent-snapshots";
pub(super) const SETTINGS_FILE: &str = "agent-settings.json";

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
    /// 技能发现、审阅或入库失败。
    #[error("技能操作失败：{0}")]
    Skill(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

pub(super) fn io(e: impl fmt::Display) -> HostError {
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
    /// 展示名。
    pub name: String,
    /// 一句话说明。
    #[serde(default)]
    pub description: String,
    /// 版本。
    pub version: String,
    /// 执行形态（`declarative` / `wasm` / `rust-dylib`）。
    pub kind: String,
    /// 槽位。
    pub slots: Vec<String>,
    /// 联合 SHA-256（确认时回传）。
    pub sha256: Option<String>,
    /// 来源标签。
    pub source: String,
    /// 是否启用。
    pub enabled: bool,
    /// 是否锁定版本。
    #[serde(default)]
    pub pinned: bool,
    /// 是否存在上一版本回退快照。
    pub can_rollback: bool,
    /// 清单 `[ui].label` 展示短名（若有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_label: Option<String>,
    /// 清单 `[capabilities].agent_paths` 列表（已解析清单，无需宿主再手工文本扫描 `plugin.toml`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_paths: Vec<String>,
    /// 声明的能力（权限审批与插件详情展示用）。
    pub capabilities: Value,
    /// 插件自带的 SVG 图标源码（经安全校验，<= 32 KiB，不含脚本与外链）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    /// 状态。
    #[serde(flatten)]
    pub state: LocalState,
}

/// 本机插件应用暂存更新的结果（与管理面 `ApplyUpdateResult` 语义对称）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalApplyOutcome {
    /// 是否成功落盘激活（失败自动回滚时为 `false`）。
    pub applied: bool,
    /// 插件 id。
    pub id: String,
    /// 目标版本号。
    pub version: String,
    /// 若失败自动回滚，记录还原后的旧版本。
    pub rolled_back: Option<String>,
    /// 失败并自动回滚的原因。
    pub reason: Option<String>,
}

/// 单个 Agent 插件的持久化同步快照状态（`state/agent-sync-state.json`，09-persistence-and-caching.md §3.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentSyncRecord {
    /// 最近一次落盘生成的快照 ID（用于重启后仍可一键回滚）。
    pub last_snapshot_id: String,
    /// 最近一次落盘时间（Unix 秒）。
    pub last_synced_at: u64,
    /// 受管文件虚拟路径 → 落盘后文本的 SHA-256。
    #[serde(default)]
    pub managed_files_sha256: BTreeMap<String, String>,
    /// 是否检测到手动漂移。
    #[serde(default)]
    pub drift_detected: bool,
    /// 已写入系统钥匙串的条目（只存指纹）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keychain: Vec<KeychainRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AgentSyncStateFile {
    #[serde(default = "sync_state_schema")]
    pub(super) schema_version: u32,
    #[serde(default)]
    pub(super) agents: BTreeMap<String, AgentSyncRecord>,
}

fn sync_state_schema() -> u32 {
    1
}

impl Default for AgentSyncStateFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            agents: BTreeMap::new(),
        }
    }
}

pub(super) struct Record {
    pub(super) candidate: Option<Candidate>,
    pub(super) rejected_manifest: Option<Manifest>,
    pub(super) rejected_source: Option<String>,
    pub(super) dir: PathBuf,
    pub(super) state: LocalState,
    pub(super) icon_svg: Option<String>,
    pub(super) pinned: bool,
    pub(super) can_rollback: bool,
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn host_version() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0))
}

/// 本机插件宿主。
pub struct LocalHost {
    pub(super) dirs: Dirs,
    pub(super) data_dir: PathBuf,
    pub(super) loader: Loader,
    pub(super) probe: FsLocalProbe,
    pub(super) executor: SyncExecutor,
    pub(super) ledger: Mutex<TrustLedger>,
    pub(super) active: Mutex<BTreeSet<String>>,
    pub(super) records: Mutex<BTreeMap<String, Record>>,
    pub(super) agent_detections: Mutex<BTreeMap<String, (bool, Option<String>)>>,
    pub(super) refresh_lock: tokio::sync::Mutex<()>,
    pub(super) settings: Arc<LocalSettings>,
    pub(super) plugin_transport: Arc<ReqwestTransport>,
    pub(super) http_policy: HttpPolicy,
    pub(super) saved_settings: Mutex<BTreeMap<String, BTreeMap<String, Value>>>,
    pub(super) settings_io_lock: Mutex<()>,
    pub(super) sync_state: Mutex<AgentSyncStateFile>,
    pub(super) http: RwLock<zenpie_x::ota::HttpClient>,
    pub(super) staged: Mutex<BTreeMap<String, Staged>>,
    pub(super) host_policy: HostPolicy,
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
    /// 以当前用户的配置目录启动本机插件宿主（接入当前平台的系统钥匙串）。
    pub fn open_for_current_user(data_dir: PathBuf) -> Result<Self, HostError> {
        let home =
            zenpie_x::dirs::home_dir().ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        Ok(
            Self::open(data_dir, FsLocalProbe::for_current_user(home))?
                .with_keychain(os_keychain()),
        )
    }

    /// 以当前用户的配置目录和完整 `Dirs` 启动本机插件宿主（接入当前平台的系统钥匙串）。
    pub fn open_for_current_user_dirs(dirs: Dirs) -> Result<Self, HostError> {
        let home =
            zenpie_x::dirs::home_dir().ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        Ok(
            Self::open_with_dirs(dirs, FsLocalProbe::for_current_user(home))?
                .with_keychain(os_keychain()),
        )
    }

    /// 打开 `<data>`：插件在 `<data>/plugins`，账本、启用集合与回滚快照也放在 `<data>` 下。
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`（测试传沙箱目录）；不接系统钥匙串。
    pub fn open(data_dir: impl Into<PathBuf>, probe: FsLocalProbe) -> Result<Self, HostError> {
        let data_dir = data_dir.into();
        let dirs = Dirs::from_data_dir(&data_dir);
        Self::open_with_dirs(dirs, probe)
    }

    /// 以完整 `Dirs` 打开本机插件宿主（支持 `~/.zenpie/` 的 `config/`、`data/`、`state/`、`cache/` 分层）。
    pub fn open_with_dirs(dirs: Dirs, probe: FsLocalProbe) -> Result<Self, HostError> {
        let data_dir = dirs.data.clone();
        let probe = probe.with_skills_dir(data_dir.join("skills"));
        let ledger = match std::fs::read_to_string(data_dir.join(LEDGER_FILE)) {
            Ok(t) => TrustLedger::from_toml(&t).map_err(io)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
            Err(e) => return Err(io(e)),
        };
        let active: BTreeSet<String> = std::fs::read(data_dir.join(ACTIVE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let settings = Arc::new(LocalSettings::new(data_dir.clone()));
        let saved: BTreeMap<String, BTreeMap<String, Value>> =
            std::fs::read(data_dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
        for (plugin, modules) in &saved {
            for (module, value) in modules {
                settings.memory.set(plugin, module, value.clone());
            }
        }
        // 读取重启连续性同步快照状态（损坏时自动备份 .corrupt.<ts> 并回退默认）
        let (sync_state, _quarantined): (AgentSyncStateFile, _) =
            zenpie_x::load_json_or_quarantine(&dirs.agent_sync_state_path());
        let host_policy = HostPolicy::default();
        let staged = discovery::load_valid_staged(&dirs.state, &host_policy);
        let net_cfg = zenpie_x::proxy::load_network_config(&dirs).ok();
        let http_policy = HttpPolicy::default();
        let plugin_net = zenpie_core::net::NetConfig {
            network: net_cfg.clone(),
            ..zenpie_core::net::NetConfig::default()
        };
        let plugin_http =
            zenpie_core::net::plugin_http_client(&plugin_net, !http_policy.allow_private_ip)
                .map_err(io)?;
        let plugin_transport = Arc::new(ReqwestTransport::new(plugin_http));
        let services = HostServices {
            http: Some(Arc::clone(&plugin_transport) as Arc<dyn HttpTransport>),
            http_policy,
            local_probe: Some(Arc::new(probe.clone())),
            settings: Some(Arc::clone(&settings) as Arc<dyn zenpie_host::wasm::SettingsProvider>),
            storage: Some(Arc::new(DirStorage::new(data_dir.join("plugins")))),
            ..HostServices::default()
        };
        let loader = Loader::new(WasmRuntime::default(), Arc::new(SlotBus::new()), services);
        let http = net_cfg
            .as_ref()
            .and_then(|cfg| zenpie_x::ota::http_client_with_network_config(&[], cfg).ok())
            .map_or_else(|| zenpie_x::ota::http_client().map_err(io), Ok)?;
        let host = Self {
            plugin_transport,
            http_policy,
            probe: probe.clone(),
            executor: SyncExecutor::new(probe, data_dir.join(SNAPSHOT_DIR))
                .with_skills_root(data_dir.join("skills")),
            dirs,
            data_dir,
            loader,
            ledger: Mutex::new(ledger),
            active: Mutex::new(active),
            records: Mutex::new(BTreeMap::new()),
            agent_detections: Mutex::new(BTreeMap::new()),
            refresh_lock: tokio::sync::Mutex::new(()),
            settings,
            saved_settings: Mutex::new(saved),
            settings_io_lock: Mutex::new(()),
            sync_state: Mutex::new(sync_state),
            http: RwLock::new(http),
            staged: Mutex::new(staged),
            host_policy,
        };
        host.settings.set_active_skills(host.skills_hub());
        Ok(host)
    }

    pub(super) fn http_client(&self) -> zenpie_x::ota::HttpClient {
        self.http
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 替换出站索引/下载 HTTP 客户端（如追加企业自签 CA 或测试 CA）。
    pub fn with_http_client(self, http: zenpie_x::ota::HttpClient) -> Self {
        *self.http.write().unwrap_or_else(PoisonError::into_inner) = http;
        self
    }

    /// 替换系统钥匙串后端（`None` 关闭，计划里的钥匙串条目不进预览）。
    #[must_use]
    pub fn with_keychain(mut self, keychain: Option<Arc<dyn KeychainStore>>) -> Self {
        self.executor = self.executor.with_keychain(keychain);
        self
    }

    /// 重新读取 `<config>/network.toml` 并热替换本机宿主的出站 HTTP 客户端与插件 `ReqwestTransport`，
    /// 使更新代理配置后无需重启即可影响本机插件更新检查、技能下载与插件出站 `http-send`。
    pub fn refresh_http_client(&self) -> Result<(), HostError> {
        let cfg = zenpie_x::proxy::load_network_config(&self.dirs).map_err(io)?;
        let next = zenpie_x::ota::http_client_with_network_config(&[], &cfg).map_err(io)?;
        let plugin_net = zenpie_core::net::NetConfig {
            network: Some(cfg),
            ..zenpie_core::net::NetConfig::default()
        };
        let next_plugin =
            zenpie_core::net::plugin_http_client(&plugin_net, !self.http_policy.allow_private_ip)
                .map_err(io)?;
        *self.http.write().unwrap_or_else(PoisonError::into_inner) = next;
        self.plugin_transport.swap_client(next_plugin);
        Ok(())
    }

    /// 写入插件某个模块的设置（桌面端能力中心同步过来的配置，插件经 `settings` 导入读取）。
    /// 持久化到 `<data>/agent-settings.json` 后立即对插件生效。
    pub fn set_settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        mut value: Value,
    ) -> Result<(), HostError> {
        zenpie_host::discovery::check_plugin_id(plugin_id)
            .map_err(|e| HostError::NotFound(e.to_string()))?;
        if self.skills_hub().as_deref() == Some(plugin_id)
            || (module_id == "default" && value.get("skills").is_some_and(Value::is_array))
        {
            self.settings
                .compact_for_persistence(plugin_id, module_id, &mut value)?;
        }
        let _io_guard = lock(&self.settings_io_lock);
        let (next, bytes) = {
            let saved = lock(&self.saved_settings);
            let mut next = saved.clone();
            next.entry(plugin_id.to_string())
                .or_default()
                .insert(module_id.to_string(), value.clone());
            let bytes = serde_json::to_vec_pretty(&next).map_err(io)?;
            (next, bytes)
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(SETTINGS_FILE), &bytes)
            .map_err(io)?;
        *lock(&self.saved_settings) = next;
        self.settings.memory.set(plugin_id, module_id, value);
        Ok(())
    }

    /// 读插件设置。受管技能在界面只显示元数据，运行时由活跃 `Slot::Skills` 插件按需懒读。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        if self.skills_hub().as_deref() == Some(plugin_id)
            && let Ok(value) = self.settings.view(plugin_id, module_id)
        {
            return value;
        }
        self.settings
            .memory
            .settings(plugin_id, module_id, None)
            .unwrap_or_else(|_| json!({}))
    }

    fn require_active_skills_plugin(&self) -> Result<String, HostError> {
        self.active_skills_plugin()
            .ok_or_else(|| HostError::Skill("未激活 Skills 插件".into()))
    }

    /// 秒读活跃 `Slot::Skills` 插件内缓存的默认目录查询（`cache_only = true`，零外网请求）。
    pub async fn cached_skill_search(&self, query: &str) -> Result<Option<SearchPage>, HostError> {
        let id = self.require_active_skills_plugin()?;
        let raw = self
            .ui_call(
                &id,
                "invoke-action",
                json!({
                    "action": "skills-search",
                    "query": query,
                    "cache_only": true,
                    "force": false,
                    "now_unix_secs": zenpie_x::now_unix_secs(),
                }),
            )
            .await?;
        skills_discovery::parse_plugin_search_page(raw)
    }

    /// 委托活跃 `Slot::Skills` 插件执行默认目录搜索与 SWR 缓存校验。
    pub async fn search_skills(
        &self,
        query: &str,
        force: bool,
    ) -> Result<Option<SearchPage>, HostError> {
        let id = self.require_active_skills_plugin()?;
        let raw = self
            .ui_call(
                &id,
                "invoke-action",
                json!({
                    "action": "skills-search",
                    "query": query,
                    "cache_only": false,
                    "force": force,
                    "now_unix_secs": zenpie_x::now_unix_secs(),
                }),
            )
            .await?;
        skills_discovery::parse_plugin_search_page(raw)
    }

    /// 委托活跃 `Slot::Skills` 插件解析 GitHub 仓库及可选子目录，并经宿主严格校验后返回固定提交候选列表。
    pub async fn discover_skills(
        &self,
        repository: &str,
        skill: Option<&str>,
    ) -> Result<RepositorySkills, HostError> {
        let id = self.require_active_skills_plugin()?;
        let raw = self
            .ui_call(
                &id,
                "invoke-action",
                json!({
                    "action": "skills-discover",
                    "repository": repository,
                    "skill": skill,
                    "now_unix_secs": zenpie_x::now_unix_secs(),
                }),
            )
            .await?;
        skills_discovery::parse_plugin_discover(raw)
    }

    /// 拉取固定提交的文件，生成只读审阅。
    pub async fn review_skill(
        &self,
        repository: &RepositorySkills,
        path: &str,
    ) -> Result<Review, HostError> {
        let http = self.http_client();
        skills_discovery::review(&http, repository, path).await
    }

    /// 将用户确认过的同一份字节写入本机技能库。
    pub fn install_skill(
        &self,
        plugin: &str,
        review: &Review,
        agents: Vec<String>,
    ) -> Result<String, HostError> {
        if self.skills_hub().as_deref() != Some(plugin) {
            return Err(HostError::Skill("Skills 总控插件已切换，请重新审阅".into()));
        }
        self.settings.install(plugin, review, agents)
    }

    /// 安全删除由 `skills-lock.json` 登记的远程受管技能及其目录。
    pub fn delete_remote_skill(&self, id: &str) -> Result<bool, HostError> {
        self.settings.delete_remote_skill(id)
    }

    /// 安全删除本机受管技能（同时覆盖远程锁定技能与 `<data>/skills/local/<id>` 本地受管技能），
    /// 并清理相关技能插件设置中的 `skills` 与 `assignments` 登记。
    pub fn delete_skill(&self, id: &str) -> Result<bool, HostError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let mut plugin_ids = Vec::new();
        if let Some(pid) = self.installed_skills_plugin() {
            plugin_ids.push(pid);
        }
        for pid in self.existing_skills_settings_plugins() {
            if !plugin_ids.contains(&pid) {
                plugin_ids.push(pid);
            }
        }
        let stored_rel_path = plugin_ids.iter().find_map(|pid| {
            let settings = self.settings(pid, "default");
            settings
                .get("skills")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find_map(|item| {
                        let matches = item
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(trimmed));
                        matches
                            .then(|| item.get("path").and_then(Value::as_str).map(str::to_string))
                            .flatten()
                    })
                })
        });

        let mut removed = self
            .settings
            .delete_skill(trimmed, stored_rel_path.as_deref())?;

        for pid in plugin_ids {
            let mut settings = self.settings(&pid, "default");
            let mut changed = false;
            for key in ["skills", "assignments"] {
                if let Some(arr) = settings.get_mut(key).and_then(Value::as_array_mut) {
                    let before = arr.len();
                    arr.retain(|item| {
                        !item
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case(trimmed))
                    });
                    if arr.len() != before {
                        changed = true;
                    }
                }
            }
            if changed {
                self.set_settings(&pid, "default", settings)?;
                removed = true;
            }
        }
        Ok(removed)
    }

    /// 按需读取受管技能的 `SKILL.md` 正文（在后台会话线程中调用，避免渲染线程同步 I/O）。
    pub fn read_skill_markdown(
        &self,
        skill_id: &str,
        rel_path_hint: Option<&str>,
    ) -> Result<Option<String>, HostError> {
        self.settings.read_skill_markdown(skill_id, rel_path_hint)
    }

    /// 检查给定本机插件 ID 是否已扫描登记（纯内存 $O(\log N)$ 查询，零磁盘 I/O）。
    pub fn has_plugin(&self, id: &str) -> bool {
        lock(&self.records).contains_key(id)
    }

    fn resolve_external_skill_dirs(&self) -> Result<(PathBuf, Option<PathBuf>), HostError> {
        let caps = zenpie_host::Capabilities {
            agent_paths: vec!["$HOME/**".into(), "$CONFIG_DIR/**".into()],
            ..zenpie_host::Capabilities::default()
        };
        let home = self
            .probe
            .resolve_for_write(&caps, "$HOME/.zenpie-home-probe")
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(zenpie_x::dirs::home_dir)
            .ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        let config_dir = self
            .probe
            .resolve_for_write(&caps, "$CONFIG_DIR/.zenpie-config-probe")
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Ok((home, config_dir))
    }

    fn installed_skills_plugin(&self) -> Option<String> {
        if let Some(active) = self.active_skills_plugin() {
            return Some(active);
        }
        {
            let records = lock(&self.records);
            if let Some(id) = records.iter().find_map(|(id, r)| {
                r.candidate
                    .as_ref()
                    .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
                    .then(|| id.clone())
            }) {
                return Some(id);
            }
        }
        let scan = zenpie_host::scan_root(&self.plugins_dir(), &self.host_policy);
        scan.plugins
            .into_iter()
            .find(|p| p.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
            .map(|p| p.manifest.id)
    }

    fn existing_skills_settings_plugins(&self) -> Vec<String> {
        let saved = lock(&self.saved_settings);
        saved
            .iter()
            .filter_map(|(pid, mods)| {
                let def = mods.get("default")?;
                (def.get("skills").is_some_and(Value::is_array)
                    || def.get("assignments").is_some_and(Value::is_array))
                .then(|| pid.clone())
            })
            .collect()
    }

    fn registered_external_skill_ids(&self) -> Result<BTreeSet<String>, HostError> {
        let mut candidates = Vec::new();
        if let Some(pid) = self.installed_skills_plugin() {
            candidates.push(pid);
        }
        for pid in self.existing_skills_settings_plugins() {
            if !candidates.contains(&pid) {
                candidates.push(pid);
            }
        }
        if candidates.is_empty() {
            return self.settings.registered_ids("_");
        }
        let mut merged = BTreeSet::new();
        for pid in candidates {
            merged.extend(self.settings.registered_ids(&pid)?);
        }
        Ok(merged)
    }

    fn resolve_skills_plugin_for_adopt(&self) -> Result<String, HostError> {
        if let Some(pid) = self.installed_skills_plugin() {
            return Ok(pid);
        }
        if let Some(pid) = self.existing_skills_settings_plugins().into_iter().next() {
            return Ok(pid);
        }
        Err(HostError::Skill(
            "未安装或未启用 Skills 插件，请先安装后再纳管外部技能".into(),
        ))
    }

    fn derive_agent_skill_roots(
        &self,
        home_dir: &Path,
        config_dir: Option<&Path>,
    ) -> Vec<AgentSkillRoot> {
        let manifests: Vec<Manifest> = {
            let records = lock(&self.records);
            if records.is_empty() {
                let scan = zenpie_host::scan_root(&self.plugins_dir(), &self.host_policy);
                scan.plugins
                    .into_iter()
                    .map(|p| p.manifest)
                    .chain(scan.incompatible.into_iter().map(|(p, _)| p.manifest))
                    .collect()
            } else {
                records
                    .values()
                    .filter_map(|r| {
                        r.candidate
                            .as_ref()
                            .map(|c| c.manifest.clone())
                            .or_else(|| r.rejected_manifest.clone())
                    })
                    .collect()
            }
        };

        let mut out = Vec::new();
        for manifest in &manifests {
            out.extend(skills_external::extract_agent_skill_roots(
                manifest, home_dir, config_dir,
            ));
        }
        out
    }

    /// 返回由已安装 `Slot::Agent` 插件清单动态推导出的全部 Agent 外部技能根目录。
    pub fn agent_skill_roots(&self) -> Result<Vec<AgentSkillRoot>, HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        Ok(self.derive_agent_skill_roots(&home_dir, config_dir.as_deref()))
    }

    /// 扫描本机各已安装 Agent 全局技能目录与未登记的本地技能目录。
    pub fn scan_external_skills(&self) -> Result<Vec<ExternalSkill>, HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        let agent_roots = self.derive_agent_skill_roots(&home_dir, config_dir.as_deref());
        let registered = self.registered_external_skill_ids()?;
        skills_external::scan_external_skills_with_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            &registered,
        )
    }

    /// 将外部全局技能纳管进 ZenPie 受管技能库（支持移动共管与仅复制两种模式）。
    pub fn adopt_external_skill(
        &self,
        req: AdoptExternalSkillRequest,
    ) -> Result<AdoptExternalSkillResult, HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        let agent_roots = self.derive_agent_skill_roots(&home_dir, config_dir.as_deref());
        let plugin_id = self.resolve_skills_plugin_for_adopt()?;
        let registered = self.registered_external_skill_ids()?;
        let dirs = ExternalSkillDirs {
            home_dir: &home_dir,
            config_dir: config_dir.as_deref(),
            data_dir: &self.data_dir,
            agent_roots: &agent_roots,
        };
        let adopted_from_logical = skills_external::sanitize_adopted_from(&req.source_path, &dirs);
        skills_external::adopt_external_skill_with(
            &dirs,
            &req,
            &registered,
            |id| self.settings.is_remote_locked(id),
            |id, name, description, managed_rel_path, assignment| {
                let current = self.settings(&plugin_id, "default");
                let updated = skills_external::upsert_adopted_skill_settings(
                    current,
                    id,
                    name,
                    description,
                    managed_rel_path,
                    &adopted_from_logical,
                    assignment,
                )?;
                self.set_settings(&plugin_id, "default", updated)
            },
        )
    }

    /// 安全清理已知外部技能根目录下的悬空符号链接或失效目录联接点。
    pub fn remove_broken_external_link(&self, path: &Path) -> Result<(), HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        let agent_roots = self.derive_agent_skill_roots(&home_dir, config_dir.as_deref());
        skills_external::remove_broken_external_link_under_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            path,
        )
    }

    /// 安全删除 `<data>/skills/local` 下未登记且缺少有效 `SKILL.md` 的无效目录。
    pub fn remove_invalid_local_skill(&self, path: &Path) -> Result<(), HostError> {
        let registered = self.registered_external_skill_ids()?;
        skills_external::remove_invalid_local_skill_under(&self.data_dir, &registered, path)
    }

    /// 安全删除已知外部技能根目录下的未纳管技能目录或链接。
    pub fn remove_external_skill(&self, paths: &[PathBuf]) -> Result<usize, HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        let agent_roots = self.derive_agent_skill_roots(&home_dir, config_dir.as_deref());
        let registered = self.registered_external_skill_ids()?;
        skills_external::remove_external_skill_under_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            &registered,
            paths,
        )
    }

    /// Whether any external `skills` slot plugin is installed on disk.
    pub fn has_installed_skills_plugin(&self) -> bool {
        lock(&self.records).values().any(|r| {
            r.candidate
                .as_ref()
                .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
        })
    }

    /// Whether an external `Slot::Skills` plugin is currently active.
    pub fn skills_enabled(&self) -> bool {
        self.active_skills_plugin().is_some()
    }

    /// External active `skills` slot plugin ID, if one is explicitly installed and enabled.
    pub fn active_skills_plugin(&self) -> Option<String> {
        lock(&self.records).iter().find_map(|(id, r)| {
            let c = r.candidate.as_ref()?;
            (r.state == LocalState::Active
                && c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
            .then(|| id.clone())
        })
    }

    /// 当前上线的 `skills` 总控插件 id（纯插件模式：未激活 `Slot::Skills` 插件时返回 `None`）。
    pub fn skills_hub(&self) -> Option<String> {
        self.active_skills_plugin()
    }

    /// 调用活跃 `Slot::Skills` 插件的 `skills-hub` 接口（`list-index` / `load-skill` / `load-asset`）。
    pub async fn call_skills(&self, function: &str, args: Value) -> Result<Value, HostError> {
        let id = self.require_active_skills_plugin()?;
        let plugin = self
            .loader
            .plugin(&id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = serde_json::to_vec(&args).map_err(io)?;
        plugin
            .call(
                &CallContext::host(),
                Slot::Skills.wit_interface(),
                function,
                bytes,
            )
            .await
            .map_err(|e| HostError::Plugin(e.into_plugin_error().to_string()))?
            .into_result()
            .map_err(|e| HostError::Plugin(e.to_string()))
    }

    /// Invoke a local plugin's `ui-decl` export (`describe` / `render-view` / `invoke-action`).
    pub async fn ui_call(
        &self,
        plugin_id: &str,
        method: &str,
        args: Value,
    ) -> Result<Value, HostError> {
        if !["describe", "render-view", "invoke-action"].contains(&method) {
            return Err(HostError::Plugin(format!("未知界面方法 `{method}`")));
        }
        let plugin = self
            .loader
            .plugin(plugin_id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = serde_json::to_vec(&args).map_err(io)?;
        plugin
            .call(&CallContext::host(), "ui-decl", method, bytes)
            .await
            .map_err(|e| HostError::Plugin(e.into_plugin_error().to_string()))?
            .into_result()
            .map_err(|e| HostError::Plugin(e.to_string()))
    }

    pub(super) fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// 落盘执行器（回滚与快照列表）。
    pub fn executor(&self) -> &SyncExecutor {
        &self.executor
    }

    /// 数据目录。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 完整标准目录。
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }
}
