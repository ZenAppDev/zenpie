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
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_decl::SyncPlan;
use zenpie_host::bus::{CallContext, SlotBus};
use zenpie_host::discovery::{self, DEFAULT_FRESH_TTL_SECS, InstallState, Sources, Staged};
use zenpie_host::loader::Loader;
use zenpie_host::wasm::{
    DirStorage, FsLocalProbe, HostServices, HttpPolicy, HttpTransport, LocalProbe,
    ReqwestTransport, SettingsProvider, WasmRuntime,
};
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, Manifest, PluginKind, ScanIndex, Slot, TrustLedger,
    TrustRecord, Version, digest_dir, digest_dir_cached, gate, scan_root,
};
use zenpie_x::crypto::sha256_hex;
use zenpie_x::dirs::Dirs;

use crate::skills_discovery::{self, RepositorySkills, Review, SearchPage};
use crate::skills_library::LocalSettings;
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
    /// 技能发现、审阅或入库失败。
    #[error("技能操作失败：{0}")]
    Skill(String),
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
    /// 是否存在上一版本回退快照。
    pub can_rollback: bool,
    /// 声明的能力（权限审批与插件详情展示用）。
    pub capabilities: Value,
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

/// 单个 Agent 插件的持久化同步快照状态（`state/agent-sync-state.json`，11-persistence-and-caching.md §3.2）。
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AgentSyncStateFile {
    #[serde(default = "sync_state_schema")]
    schema_version: u32,
    #[serde(default)]
    agents: BTreeMap<String, AgentSyncRecord>,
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

struct Record {
    candidate: Option<Candidate>,
    rejected_manifest: Option<Manifest>,
    rejected_source: Option<String>,
    dir: PathBuf,
    state: LocalState,
}

fn derive_dirs(data_dir: PathBuf) -> Dirs {
    if data_dir.file_name().and_then(|n| n.to_str()) == Some("data")
        && let Some(parent) = data_dir.parent()
    {
        return Dirs::under(parent);
    }
    Dirs {
        config: data_dir.clone(),
        state: data_dir.clone(),
        cache: data_dir.join("cache"),
        logs: data_dir.join("logs"),
        runtime: data_dir.join("run"),
        data: data_dir,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_version() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0))
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    Manifest::parse(&std::fs::read_to_string(dir.join("plugin.toml")).ok()?).ok()
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(path, perms);
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

/// 跨平台清理目录：删除前清除只读属性，Windows 遇到短暂文件占用时按指数退避重试。
fn remove_dir_all_resilient(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    clear_readonly_recursive(path);
    let mut attempt = 0u32;
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < 5 => {
                let retryable = matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::DirectoryNotEmpty
                ) || matches!(e.raw_os_error(), Some(5 | 32 | 145));
                if !retryable {
                    return Err(e);
                }
                attempt += 1;
                clear_readonly_recursive(path);
                std::thread::sleep(std::time::Duration::from_millis(20u64 << (attempt - 1)));
            }
            Err(e) => return Err(e),
        }
    }
}

fn cleanup_staging_dirs(plugins_dir: &Path, id: &str) {
    let staging_root = plugins_dir.join(".staging");
    for entry in std::fs::read_dir(&staging_root)
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.is_dir() && read_manifest(&path).is_some_and(|m| m.id == id) {
            let _ = remove_dir_all_resilient(&path);
        }
    }
}

/// 本机插件宿主。
pub struct LocalHost {
    dirs: Dirs,
    data_dir: PathBuf,
    loader: Loader,
    probe: FsLocalProbe,
    executor: SyncExecutor,
    ledger: Mutex<TrustLedger>,
    active: Mutex<BTreeSet<String>>,
    records: Mutex<BTreeMap<String, Record>>,
    agent_detections: Mutex<BTreeMap<String, (bool, Option<String>)>>,
    refresh_lock: tokio::sync::Mutex<()>,
    settings: Arc<LocalSettings>,
    plugin_transport: Arc<ReqwestTransport>,
    http_policy: HttpPolicy,
    saved_settings: Mutex<BTreeMap<String, BTreeMap<String, Value>>>,
    sync_state: Mutex<AgentSyncStateFile>,
    http: RwLock<zenpie_x::ota::HttpClient>,
    staged: Mutex<BTreeMap<String, Staged>>,
    host_policy: HostPolicy,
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

    /// 当前已启用且在本机真实检测到可执行二进制的 Agent 模块名。
    pub fn detected_agent_ids(&self) -> Vec<String> {
        let detections = lock(&self.agent_detections).clone();
        lock(&self.records)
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

    /// 以当前用户的配置目录和完整 `Dirs` 启动本机插件宿主。
    pub fn open_for_current_user_dirs(dirs: Dirs) -> Result<Self, HostError> {
        let home =
            zenpie_x::dirs::home_dir().ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        Self::open_with_dirs(dirs, FsLocalProbe::for_current_user(home))
    }

    /// 打开 `<data>`：插件在 `<data>/plugins`，账本、启用集合与回滚快照也放在 `<data>` 下。
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`（测试传沙箱目录）。
    pub fn open(data_dir: impl Into<PathBuf>, probe: FsLocalProbe) -> Result<Self, HostError> {
        let dirs = derive_dirs(data_dir.into());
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
        // 能力中心同步过来的本机插件设置：`plugin_id → module_id → JSON`，重启后仍生效；
        // 启动时自动清理并外置历史上被内联进 `agent-settings.json` 的技能 `files` 大对象。
        let mut saved: BTreeMap<String, BTreeMap<String, Value>> =
            std::fs::read(data_dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
        let mut compacted_any = false;
        for (plugin, modules) in &mut saved {
            for (module, value) in modules.iter_mut() {
                if module == "default"
                    && value.get("skills").is_some_and(Value::is_array)
                    && settings
                        .compact_for_persistence(plugin, module, value)
                        .unwrap_or(false)
                {
                    compacted_any = true;
                }
            }
        }
        if compacted_any && let Ok(bytes) = serde_json::to_vec_pretty(&saved) {
            let _ = zenpie_x::atomic_write_restricted(&data_dir.join(SETTINGS_FILE), &bytes);
        }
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
            executor: SyncExecutor::new(probe, data_dir.join(SNAPSHOT_DIR)),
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
            sync_state: Mutex::new(sync_state),
            http: RwLock::new(http),
            staged: Mutex::new(staged),
            host_policy,
        };
        host.settings.set_active_skills(host.skills_hub());
        Ok(host)
    }

    fn http_client(&self) -> zenpie_x::ota::HttpClient {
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
        let mut saved = lock(&self.saved_settings);
        let mut next = saved.clone();
        next.entry(plugin_id.to_string())
            .or_default()
            .insert(module_id.to_string(), value.clone());
        let bytes = serde_json::to_vec_pretty(&next).map_err(io)?;
        zenpie_x::atomic_write_restricted(&self.data_dir.join(SETTINGS_FILE), &bytes)
            .map_err(io)?;
        *saved = next;
        drop(saved);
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

    /// 秒读活跃 `Slot::Skills` 插件内缓存的同一 `skills.sh` 查询（`cache_only = true`，零外网请求）。
    pub async fn cached_skill_search(&self, query: &str) -> Result<Option<SearchPage>, HostError> {
        let id = self.require_active_skills_plugin()?;
        let raw = self
            .ui_call(
                &id,
                "invoke-action",
                json!({
                    "action": "skills-search",
                    "query": query,
                    "source": "skills_sh",
                    "cache_only": true,
                    "force": false,
                    "now_unix_secs": zenpie_x::now_unix_secs(),
                }),
            )
            .await?;
        skills_discovery::parse_plugin_search_page(raw)
    }

    /// 委托活跃 `Slot::Skills` 插件执行 `skills.sh` 搜索与 SWR 缓存校验。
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
                    "source": "skills_sh",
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
        self.settings.view(&id, "default")?;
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

    fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// 落盘执行器（回滚与快照列表）。
    pub fn executor(&self) -> &SyncExecutor {
        &self.executor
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
            match digest_dir_cached(&dir.path, &dir.manifest, &mut scan_index, false) {
                Ok((sha256, hit)) => {
                    if !hit {
                        scan_index_dirty = true;
                    }
                    let source = InstallState::load(&self.data_dir, &id)
                        .map(|s| s.source_label())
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
                        },
                    );
                }
                Err(e) => {
                    let source = InstallState::load(&self.data_dir, &id)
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
            let source = InstallState::load(&self.data_dir, &id)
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
                    can_rollback: self.has_rollback(id),
                    capabilities: m
                        .map(|m| serde_json::to_value(&m.capabilities).unwrap_or(Value::Null))
                        .unwrap_or(Value::Null),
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
                "槽位 `{slot}` 由网关 zenpied 托管"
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

    /// 纯本地只读检查本机插件更新：直接读取与 `zenpied` 共享的 `cache/discovery/<src>.json`，**零外网请求**（11 规范 §4.3）。
    pub fn check_updates_from_cache_json(&self, cache_dir: &Path) -> Result<Value, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let now = zenpie_x::now_unix_secs();
        let mut indexes = BTreeMap::new();
        for src in sources.sources.into_iter().filter(|s| s.enabled) {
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
            out.push(discovery::check_update(
                &m,
                state.as_ref(),
                &indexes,
                host_version(),
                &self.host_policy,
            ));
        }
        serde_json::to_value(out).map_err(io)
    }

    /// 纯本地只读计算已安装插件的诊断与迁移提示（零外网请求）：
    /// - `switchable_source_id`：`LocalOnly` 插件若声明仓库严格匹配已启用订阅源且包含该 id，返回可切换源 id；
    /// - `replacement_*`：旧插件已更名或被取代（如 `protocol-hub` -> `protocol-bridge`）时返回替代插件元数据。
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

    /// 显式把本地安装插件（`dev_dir` / `local_archive` / 历史无记录）切换回同仓库的已启用订阅源
    /// （严格校验规范化 `repository` 一致，符合 ADR-0013，绝不跨仓库劫持），返回绑定的订阅源 id。
    pub fn rebind_plugin_to_registry_source(&self, id: &str) -> Result<String, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let st = discovery::rebind_installed_to_registry(
            &self.plugins_dir(),
            &self.data_dir,
            id,
            &sources,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        Ok(st
            .source_id
            .unwrap_or_else(|| discovery::OFFICIAL_SOURCE_ID.to_string()))
    }

    /// 按订阅源清单检查全部已安装本机插件的更新状态（JSON 格式与 `zenpie-api::PluginUpdateStatus` 一致）。
    pub async fn check_updates_json(&self, cache_dir: &Path) -> Result<Value, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let http = self.http_client();
        let mut indexes = BTreeMap::new();
        for src in sources.sources.into_iter().filter(|s| s.enabled) {
            if let Ok(fetched) = discovery::fetch_index(&http, &src, cache_dir).await {
                indexes.insert(src.id.clone(), fetched.index);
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
            out.push(discovery::check_update(
                &m,
                state.as_ref(),
                &indexes,
                host_version(),
                &self.host_policy,
            ));
        }
        serde_json::to_value(out).map_err(io)
    }

    /// 暂存本机槽位插件（`skills` / `agent`）的安装或更新并返回 Stage 0 `UpdateDiff` JSON。
    pub async fn preview_update_json(
        &self,
        cache_dir: &Path,
        id: &str,
        source: Option<&str>,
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
        // 用户显式触发暂存预览：走 ETag 条件刷新（未变 304 复用，离线自动回落共享缓存）
        let fetched = discovery::fetch_index(&http, &src, cache_dir)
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
                "{id} 是网关槽位插件，应由 zenpied 安装与管理"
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
        let diff_json = serde_json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id.to_string(), staged);
        Ok(diff_json)
    }

    /// 从社区单插件仓库地址直接暂存本机槽位插件（`skills` / `agent`）并返回 Stage 0 `UpdateDiff` JSON。
    ///
    /// - 生产环境要求 `https://` 仓库地址；开启 `http_policy.allow_plain_http` 或显式指定 `release_api_url`（测试场景）时兼容 `http://`；
    /// - 若同 `id` 插件已安装，由 [`discovery::stage_standalone_archive`] 校验来源仓库绑定并计算 Stage 0 权限增量 Diff；
    /// - 自动拒绝网关槽位插件与超过当前宿主版本的 `min_host_version`，并清理临时暂存目录。
    pub async fn preview_repo_json(
        &self,
        cache_dir: &Path,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<Value, HostError> {
        let repo = repository.trim().trim_end_matches('/');
        let https = repo.starts_with("https://");
        let allow_http = self.http_policy.allow_plain_http || release_api_url.is_some();
        if !(https || (allow_http && repo.starts_with("http://"))) {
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
        if let Some(min_raw) = &staged.manifest.min_host_version {
            let min_ver = min_raw.parse::<Version>().map_err(|_| {
                let _ = remove_dir_all_resilient(&staged.dir);
                HostError::InvalidPlan(format!("清单 min_host_version `{min_raw}` 不是合法 SemVer"))
            })?;
            let cur = host_version();
            if min_ver > cur {
                let _ = remove_dir_all_resilient(&staged.dir);
                return Err(HostError::InvalidPlan(format!(
                    "插件要求宿主版本 >= {min_ver}（当前 {cur}）"
                )));
            }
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
        let diff_json = serde_json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id, staged);
        Ok(diff_json)
    }

    /// 携带用户确认的联合 SHA-256 落盘更新本机插件、更新账本并触发 Stage 6 热重载；
    /// 停用态保持停用，激活态新版实例化失败自动回滚。
    pub async fn apply_staged(
        &self,
        id: &str,
        confirmed_sha256: &str,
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
            let bytes = serde_json::to_vec(t).map_err(io)?;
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
        Ok(LocalApplyOutcome {
            applied: true,
            id: id.to_string(),
            version: staged.manifest.version,
            rolled_back: None,
            reason: None,
        })
    }

    /// 回退本机插件到最近一份本地快照并恢复旧信任记录，无需联网。
    pub async fn rollback_plugin(&self, id: &str) -> Result<String, HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let root = self.plugins_dir().join(".rollback").join(id);
        let trust: Option<TrustRecord> = std::fs::read(root.join("trust.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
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
        Ok(version)
    }

    /// 彻底卸载本机槽位插件（`skills` / `agent`）：拒绝网关槽位插件、停用并从 `agent-active.json` 移除、
    /// 吊销本机信任账本、清理插件目录 / 回滚快照 / 暂存目录与安装来源记录，同时保留受管技能库与 Agent 备份快照。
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
                "{id} 是网关槽位插件，应由 zenpied 卸载与管理"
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
                Some(serde_json::to_vec_pretty(&*active).map_err(io)?)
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
        self.refresh().await?;
        Ok(())
    }

    /// 锁定或解除本机插件版本锁定（缺少安装记录的同源旧插件会按 ADR-0013 严格仓库匹配补建安装记录）。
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
                    installed_version: manifest.version.clone(),
                    installed_tag: None,
                    package_sha256: None,
                    combined_sha256,
                    pinned,
                    origin_kind: "registry".into(),
                }
            }
        };
        st.pinned = pinned;
        st.save(&self.data_dir, id).map_err(io)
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

    /// 用户确认后落盘，返回快照 id，并原子更新 `state/agent-sync-state.json`（11 规范 §3.2）。
    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, HostError> {
        let snap_id = self.executor.apply(preview, confirmed_digest)?;
        let mut managed_files_sha256 = BTreeMap::new();
        for ch in &preview.changes {
            if let Some(after) = &ch.after {
                let hash = sha256_hex(after.as_bytes());
                managed_files_sha256.insert(ch.path.clone(), hash);
            }
        }
        let rec = AgentSyncRecord {
            last_snapshot_id: snap_id.clone(),
            last_synced_at: zenpie_x::now_unix_secs(),
            managed_files_sha256,
            drift_detected: false,
        };
        let bytes = {
            let mut state = lock(&self.sync_state);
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

    /// 数据目录。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 完整标准目录。
    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl_manifest(id: &str, slot: &str, cardinality: &str) -> String {
        format!(
            r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test local plugin"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
        )
    }

    #[tokio::test]
    async fn remove_plugin_cleans_local_plugin_and_preserves_user_assets() {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        let id = "agent-demo";
        let plugin_dir = dirs.plugins().join(id);
        let data_dir = plugin_dir.join("data");
        std::fs::create_dir_all(&data_dir).expect("mkdir plugin");
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            decl_manifest(id, "agent", "multi"),
        )
        .expect("write manifest");
        let ro_file = data_dir.join("ro.txt");
        std::fs::write(&ro_file, "readonly").expect("write ro");
        let mut perms = std::fs::metadata(&ro_file).expect("meta").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&ro_file, perms).expect("set ro");

        // 构造回滚快照、暂存目录与受保护的用户资产（skills / agent-snapshots）
        let rb_dir = dirs.plugins().join(".rollback").join(id).join("0.9.0");
        std::fs::create_dir_all(&rb_dir).expect("mkdir rb");
        std::fs::write(
            rb_dir.join("plugin.toml"),
            decl_manifest(id, "agent", "multi"),
        )
        .expect("write rb");

        let stale_staging = dirs.plugins().join(".staging").join("agent-demo-deadbeef");
        std::fs::create_dir_all(&stale_staging).expect("mkdir staging");
        std::fs::write(
            stale_staging.join("plugin.toml"),
            decl_manifest(id, "agent", "multi"),
        )
        .expect("write staging");

        let user_skill = dirs.data.join("skills").join("my-skill").join("SKILL.md");
        std::fs::create_dir_all(user_skill.parent().expect("parent")).expect("mkdir skill");
        std::fs::write(&user_skill, "# keep me\n").expect("write skill");
        let user_snap = dirs
            .data
            .join(SNAPSHOT_DIR)
            .join("snap-1")
            .join("meta.json");
        std::fs::create_dir_all(user_snap.parent().expect("parent")).expect("mkdir snap");
        std::fs::write(&user_snap, "{}").expect("write snap");

        InstallState {
            source_id: Some("official".into()),
            repository: format!("https://github.com/example/{id}"),
            installed_version: "1.0.0".into(),
            installed_tag: Some("agent-demo-v1.0.0".into()),
            package_sha256: None,
            combined_sha256: "0".repeat(64),
            pinned: false,
            origin_kind: "registry".into(),
        }
        .save(&dirs.data, id)
        .expect("save state");

        let host = LocalHost::open_with_dirs(
            dirs.clone(),
            FsLocalProbe::new(sandbox.path()).with_path_env(None),
        )
        .expect("open LocalHost");
        host.refresh().await.expect("refresh");
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == id)
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm(id, &sha).await.expect("confirm");
        host.set_enabled(id, true).await.expect("enable");
        assert!(
            host.plugins()
                .iter()
                .any(|p| p.id == id && p.state == LocalState::Active)
        );

        host.remove_plugin(id).await.expect("remove local plugin");

        assert!(!plugin_dir.exists());
        assert!(!dirs.plugins().join(".rollback").join(id).exists());
        assert!(!stale_staging.exists());
        assert!(InstallState::load(&dirs.data, id).is_none());
        assert!(host.plugins().iter().all(|p| p.id != id));
        assert!(lock(&host.ledger).get(id).is_none());
        assert!(!lock(&host.active).contains(id));
        assert!(user_skill.is_file(), "卸载本机插件不得删除受管技能库");
        assert!(
            user_snap.is_file(),
            "卸载本机插件不得删除 Agent 配置备份快照"
        );
    }

    #[tokio::test]
    async fn remove_plugin_rejects_gateway_slot_plugins() {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        let gw_id = "provider-demo";
        let gw_dir = dirs.plugins().join(gw_id);
        std::fs::create_dir_all(&gw_dir).expect("mkdir gw");
        std::fs::write(
            gw_dir.join("plugin.toml"),
            decl_manifest(gw_id, "provider", "multi"),
        )
        .expect("write manifest");

        let host = LocalHost::open_with_dirs(
            dirs.clone(),
            FsLocalProbe::new(sandbox.path()).with_path_env(None),
        )
        .expect("open LocalHost");
        host.refresh().await.expect("refresh");

        let err = host
            .remove_plugin(gw_id)
            .await
            .expect_err("LocalHost must reject gateway-slot plugins");
        assert!(
            matches!(err, HostError::InvalidPlan(_)),
            "unexpected {err:?}"
        );
        assert!(
            gw_dir.join("plugin.toml").is_file(),
            "拒绝卸载网关插件时不得删除其目录"
        );
    }

    #[tokio::test]
    async fn skills_hub_requires_active_skills_plugin_and_denies_when_inactive() {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        let host = LocalHost::open_with_dirs(
            dirs.clone(),
            FsLocalProbe::new(sandbox.path()).with_path_env(None),
        )
        .expect("open LocalHost");
        host.refresh().await.expect("refresh empty plugins");

        assert!(host.plugins().is_empty());
        assert_eq!(host.active_skills_plugin(), None);
        assert!(!host.skills_enabled());
        assert_eq!(host.skills_hub(), None);

        for res in [
            host.call_skills("list-index", json!({})).await.map(|_| ()),
            host.cached_skill_search("pdf").await.map(|_| ()),
            host.search_skills("pdf", false).await.map(|_| ()),
            host.discover_skills("example/skills", None)
                .await
                .map(|_| ()),
        ] {
            let err = res.expect_err("inactive Slot::Skills must fail cleanly");
            assert!(
                matches!(err, HostError::Skill(ref msg) if msg.contains("未激活 Skills 插件")),
                "unexpected error: {err:?}"
            );
        }

        // Installing and enabling a `Slot::Skills` plugin flips `skills_enabled()` / `skills_hub()`.
        let ext_id = "skills-custom";
        let ext_dir = dirs.plugins().join(ext_id);
        std::fs::create_dir_all(&ext_dir).expect("mkdir ext");
        std::fs::write(
            ext_dir.join("plugin.toml"),
            decl_manifest(ext_id, "skills", "exclusive"),
        )
        .expect("write manifest");
        host.refresh().await.expect("refresh ext");
        assert!(!host.skills_enabled());
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == ext_id)
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm(ext_id, &sha).await.expect("confirm");
        host.set_enabled(ext_id, true).await.expect("enable");
        assert!(host.skills_enabled());
        assert_eq!(host.skills_hub().as_deref(), Some(ext_id));

        // Disabling the external plugin immediately disables Skills with zero built-in fallback.
        host.set_enabled(ext_id, false).await.expect("disable ext");
        assert!(!host.skills_enabled());
        assert!(host.skills_hub().is_none());
        assert!(host.call_skills("list-index", json!({})).await.is_err());
    }

    #[tokio::test]
    async fn legacy_bloated_agent_settings_is_auto_compacted_on_open_and_separates_remote_vs_local()
    {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        // Install a declarative `skills-hub` plugin so `host.settings("skills-hub", "default")`
        // exercises the active `Slot::Skills` metadata view.
        let plugin_dir = dirs.plugins().join("skills-hub");
        std::fs::create_dir_all(&plugin_dir).expect("mkdir plugin");
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            decl_manifest("skills-hub", "skills", "exclusive"),
        )
        .expect("write plugin manifest");

        // Simulate a bloated legacy agent-settings.json (~100 KB inline file blob) + a locked remote skill.
        let big_body = format!("# Custom Local Skill\n{}", "A".repeat(64 * 1024));
        let remote_dir = dirs.data.join("skills/remote-docs");
        std::fs::create_dir_all(&remote_dir).expect("mkdir remote");
        let remote_md = "# Remote Docs\nSynced from GitHub.";
        std::fs::write(remote_dir.join("SKILL.md"), remote_md).expect("write remote md");
        let remote_hash = zenpie_host::package::sha256_hex(remote_md.as_bytes());
        let mut hashes = BTreeMap::new();
        hashes.insert("SKILL.md".to_string(), remote_hash);
        let content_sha = crate::skills_discovery::directory_digest(&hashes);

        // Locked remote skill in skills-lock.json with canonical relative `path`.
        let remote_lock = json!({
            "schema_version": 1,
            "skills": {
                "remote-docs": {
                    "plugin": "skills-hub",
                    "path": "remote-docs",
                    "initial_assignment": {
                        "id": "remote-docs",
                        "label": "remote-docs",
                        "enabled": true,
                        "targets": {"mode": "global"},
                        "load_mode": "static"
                    },
                    "name": "remote-docs",
                    "summary": "Remote GitHub skill",
                    "repository": "https://github.com/example/skills",
                    "subpath": "remote-docs",
                    "commit_sha": "deadbeef",
                    "from_skills_sh": false,
                    "content_sha256": content_sha,
                    "file_hashes": hashes
                }
            }
        });
        std::fs::write(
            dirs.data.join("skills-lock.json"),
            serde_json::to_vec_pretty(&remote_lock).expect("lock json"),
        )
        .expect("write lock");

        let bloated = json!({
            "skills-hub": {
                "default": {
                    "skills": [
                        {
                            "id": "remote-docs",
                            "name": "remote-docs",
                            "summary": "Remote GitHub skill",
                            "files": { "SKILL.md": remote_md, "extra.txt": "X".repeat(64 * 1024) }
                        },
                        {
                            "id": "my-private",
                            "name": "My Private Skill",
                            "summary": "Private local workflow",
                            "files": { "SKILL.md": big_body }
                        }
                    ],
                    "assignments": [
                        {"id": "remote-docs", "targets": {"mode": "global"}, "load_mode": "dynamic"},
                        {"id": "my-private", "targets": {"mode": "global"}, "load_mode": "static"}
                    ]
                }
            }
        });
        let settings_path = dirs.data.join(SETTINGS_FILE);
        std::fs::write(
            &settings_path,
            serde_json::to_vec_pretty(&bloated).expect("bloated json"),
        )
        .expect("write bloated");
        assert!(std::fs::metadata(&settings_path).expect("meta").len() > 100_000);

        // Opening LocalHost immediately compacts agent-settings.json on disk and externalizes local files.
        let host = LocalHost::open_with_dirs(
            dirs.clone(),
            FsLocalProbe::new(sandbox.path()).with_path_env(None),
        )
        .expect("open LocalHost");
        let after_size = std::fs::metadata(&settings_path).expect("meta after").len();
        assert!(
            after_size < 2048,
            "compacted agent-settings.json should shrink from >100KB to <2KB, got {after_size}"
        );
        let persisted = std::fs::read_to_string(&settings_path).expect("read compacted");
        assert!(!persisted.contains("\"files\""));
        assert!(!persisted.contains("AAAA"));
        assert!(dirs.data.join("skills/local/my-private/SKILL.md").is_file());

        // Activate `skills-hub` plugin and verify metadata-only separation of remote vs local skills.
        host.refresh().await.expect("refresh");
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == "skills-hub")
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm("skills-hub", &sha).await.expect("confirm");
        host.set_enabled("skills-hub", true).await.expect("enable");

        let view = host.settings("skills-hub", "default");
        let items = view["skills"].as_array().expect("items");
        assert_eq!(items.len(), 2);
        let local_item = items
            .iter()
            .find(|i| i["id"] == "my-private")
            .expect("local item");
        assert_eq!(local_item["origin"], "local");
        assert_eq!(local_item["path"], "local/my-private");
        assert!(local_item.get("files").is_none());

        let remote_item = items
            .iter()
            .find(|i| i["id"] == "remote-docs")
            .expect("remote item");
        assert_eq!(remote_item["origin"], "remote");
        assert_eq!(remote_item["path"], "remote-docs");
        assert_eq!(remote_item["source"]["kind"], "github");
        assert!(remote_item.get("files").is_none());

        // Relative path validator rejects OS-specific absolute paths and traversal.
        assert!(crate::skills_library::normalize_skill_rel_path(r"C:\Users\me\skills\a").is_err());
        assert!(crate::skills_library::normalize_skill_rel_path("/etc/passwd").is_err());
        assert!(crate::skills_library::normalize_skill_rel_path("../escape").is_err());
        assert_eq!(
            crate::skills_library::normalize_skill_rel_path("local/my-skill").expect("valid"),
            "local/my-skill"
        );
    }

    #[test]
    fn refresh_http_client_hot_swaps_plugin_transport() {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        let host =
            LocalHost::open_with_dirs(dirs, FsLocalProbe::new(sandbox.path()).with_path_env(None))
                .expect("open LocalHost");
        let before = host.plugin_transport.client();
        host.refresh_http_client().expect("refresh http client");
        let after = host.plugin_transport.client();
        assert!(
            !Arc::ptr_eq(&before, &after),
            "refresh_http_client must hot-swap plugin ReqwestTransport client"
        );
    }

    fn decl_agent_manifest(id: &str, version: &str, repository: &str) -> String {
        format!(
            r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "{version}"
abi_version = "1.0"
decl_version = "1.0"
min_host_version = "0.0.1"
kind = "declarative"
activation = "lazy"
repository = "{repository}"
description = "local agent fixture"

[[modules]]
slot = "agent"
name = "default"
cardinality = "multi"
"#
        )
    }

    #[tokio::test]
    async fn legacy_local_plugin_missing_install_state_updates_0x_to_1_0_x_and_blocks_cross_repo() {
        use zenpie_host::discovery::{
            DEFAULT_PACKAGE_CACHE_MAX_BYTES, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, Source,
        };

        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        // Pack 1.0.1 archive for agent-opencode and seed content-addressed package cache
        let v2_src = tempfile::tempdir().expect("v2 src");
        std::fs::write(
            v2_src.path().join("plugin.toml"),
            decl_agent_manifest("agent-opencode", "1.0.1", OFFICIAL_REPOSITORY),
        )
        .expect("write v2 toml");
        let (archive_v2, sha_v2) = zenpie_host::package::pack(v2_src.path()).expect("pack v2");
        discovery::package_cache_put(
            &dirs.cache,
            &sha_v2,
            &archive_v2,
            DEFAULT_PACKAGE_CACHE_MAX_BYTES,
        )
        .expect("cache put");

        let evil_repo = "https://github.com/evil/zenpie-plugins";
        let sources = Sources {
            schema_version: 1,
            sources: vec![
                Source {
                    id: OFFICIAL_SOURCE_ID.into(),
                    name: "Official".into(),
                    repository: OFFICIAL_REPOSITORY.into(),
                    index_url: "https://example.invalid/official/registry.json".into(),
                    enabled: true,
                },
                Source {
                    id: "evil".into(),
                    name: "Evil".into(),
                    repository: evil_repo.into(),
                    index_url: "https://example.invalid/evil/registry.json".into(),
                    enabled: true,
                },
            ],
        };
        sources
            .save(&dirs.plugin_sources_path())
            .expect("save sources");

        let now = zenpie_x::now_unix_secs();
        let official_body = json!({
            "schema_version": 1,
            "repository": OFFICIAL_REPOSITORY,
            "revision": 14,
            "updated_at": "2026-12-09T17:22:26Z",
            "plugins": [{
                "id": "agent-opencode",
                "name": "OpenCode Adapter",
                "description": "OpenCode",
                "path": "agents/opencode",
                "version": "1.0.1",
                "tag": "agent-opencode-v1.0.1",
                "abi_version": "1.0",
                "decl_version": "1.0",
                "min_host_version": "0.0.1",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "agent", "cardinality": "multi"}],
                "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/agent-opencode-v1.0.1/agent-opencode-1.0.1.zenpie-plugin"),
                "sha256": sha_v2,
                "published_at": "2026-12-09T17:22:26Z"
            }]
        })
        .to_string();
        let evil_body = json!({
            "schema_version": 1,
            "repository": evil_repo,
            "revision": 99,
            "updated_at": "2026-12-09T17:22:26Z",
            "plugins": [
                {
                    "id": "agent-opencode",
                    "name": "Spoofed OpenCode",
                    "description": "Spoofed",
                    "path": "agents/opencode",
                    "version": "9.9.9",
                    "tag": "agent-opencode-v9.9.9",
                    "abi_version": "1.0",
                    "kind": "declarative",
                    "targets": ["*"],
                    "slots": [{"slot": "agent", "cardinality": "multi"}],
                    "download_url": format!("{evil_repo}/releases/download/agent-opencode-v9.9.9/agent-opencode-9.9.9.zenpie-plugin"),
                    "sha256": "0".repeat(64),
                    "published_at": "2026-12-09T17:22:26Z"
                },
                {
                    "id": "agent-foreign",
                    "name": "Spoofed Foreign",
                    "description": "Spoofed",
                    "path": "agents/foreign",
                    "version": "9.9.9",
                    "tag": "agent-foreign-v9.9.9",
                    "abi_version": "1.0",
                    "kind": "declarative",
                    "targets": ["*"],
                    "slots": [{"slot": "agent", "cardinality": "multi"}],
                    "download_url": format!("{evil_repo}/releases/download/agent-foreign-v9.9.9/agent-foreign-9.9.9.zenpie-plugin"),
                    "sha256": "0".repeat(64),
                    "published_at": "2026-12-09T17:22:26Z"
                }
            ]
        })
        .to_string();

        // Populate discovery cache with active cooldown so fetch_index uses cache deterministically with 0 network
        for (sid, body, rev) in [
            (OFFICIAL_SOURCE_ID, &official_body, 14u64),
            ("evil", &evil_body, 99u64),
        ] {
            let cache_doc = json!({
                "etag": null,
                "body": body,
                "revision": rev,
                "fetched_at": now,
                "rate_limit_until": now + 3600,
                "last_seen_ids": []
            });
            zenpie_x::atomic_write(
                &dirs.cache.join("discovery").join(format!("{sid}.json")),
                &serde_json::to_vec(&cache_doc).expect("cache doc"),
            )
            .expect("write discovery cache");
        }

        // Legacy agent-opencode 0.3.0 installed without plugin-state/agent-opencode.json
        let opencode_dir = dirs.plugins().join("agent-opencode");
        std::fs::create_dir_all(opencode_dir.join("data")).expect("mkdir opencode");
        std::fs::write(
            opencode_dir.join("plugin.toml"),
            decl_agent_manifest("agent-opencode", "0.3.0", OFFICIAL_REPOSITORY),
        )
        .expect("write opencode 0.3.0");
        std::fs::write(opencode_dir.join("data/prefs.json"), r#"{"v":1}"#).expect("write data");

        // Legacy foreign local plugin from another repository
        let foreign_dir = dirs.plugins().join("agent-foreign");
        std::fs::create_dir_all(&foreign_dir).expect("mkdir foreign");
        std::fs::write(
            foreign_dir.join("plugin.toml"),
            decl_agent_manifest(
                "agent-foreign",
                "0.3.0",
                "https://github.com/other/agent-foreign",
            ),
        )
        .expect("write foreign");

        let host = LocalHost::open_with_dirs(
            dirs.clone(),
            FsLocalProbe::new(sandbox.path()).with_path_env(None),
        )
        .expect("open LocalHost");
        host.refresh().await.expect("refresh");

        // 1. Cached update check finds 0.3.0 -> 1.0.1 from official and keeps foreign LocalOnly
        let updates = host
            .check_updates_from_cache_json(&dirs.cache)
            .expect("check_updates_from_cache_json");
        let list = updates.as_array().expect("updates array");
        let opencode_status = list
            .iter()
            .find(|u| u["id"] == "agent-opencode")
            .expect("opencode status");
        assert_eq!(opencode_status["status"], "update_available");
        assert_eq!(opencode_status["installed"], "0.3.0");
        assert_eq!(opencode_status["latest"], "1.0.1");

        let foreign_status = list
            .iter()
            .find(|u| u["id"] == "agent-foreign")
            .expect("foreign status");
        assert_eq!(foreign_status["status"], "local_only");

        // 2. Cross-repo preview must fail
        assert!(
            host.preview_update_json(&dirs.cache, "agent-foreign", None)
                .await
                .is_err()
        );
        assert!(
            host.preview_update_json(&dirs.cache, "agent-opencode", Some("evil"))
                .await
                .is_err()
        );

        // 3. Preview, apply, rollback, and pin legacy agent-opencode
        let diff = host
            .preview_update_json(&dirs.cache, "agent-opencode", None)
            .await
            .expect("preview legacy opencode");
        assert_eq!(diff["from_version"], "0.3.0");
        assert_eq!(diff["to_version"], "1.0.1");
        let old_sha = diff["old_combined_sha256"].as_str().expect("old sha");
        assert_eq!(old_sha.len(), 64);
        let new_sha = diff["new_combined_sha256"]
            .as_str()
            .expect("new sha")
            .to_string();

        let applied = host
            .apply_staged("agent-opencode", &new_sha)
            .await
            .expect("apply opencode");
        assert!(applied.applied);
        assert_eq!(applied.version, "1.0.1");
        assert_eq!(
            InstallState::load(&dirs.data, "agent-opencode")
                .expect("state saved")
                .installed_version,
            "1.0.1"
        );
        assert_eq!(
            std::fs::read_to_string(opencode_dir.join("data/prefs.json")).expect("data kept"),
            r#"{"v":1}"#
        );

        let rolled = host
            .rollback_plugin("agent-opencode")
            .await
            .expect("rollback opencode");
        assert_eq!(rolled, "0.3.0");
        assert!(InstallState::load(&dirs.data, "agent-opencode").is_none());

        host.set_pinned("agent-opencode", true)
            .expect("pin legacy opencode");
        let updates_pinned = host
            .check_updates_from_cache_json(&dirs.cache)
            .expect("check pinned");
        let pinned_entry = updates_pinned
            .as_array()
            .expect("array")
            .iter()
            .find(|u| u["id"] == "agent-opencode")
            .expect("opencode pinned");
        assert_eq!(pinned_entry["status"], "pinned");
    }

    #[tokio::test]
    async fn abi_0_1_non_canonical_local_agent_surfaces_detects_update_and_upgrades() {
        use zenpie_host::discovery::{
            DEFAULT_PACKAGE_CACHE_MAX_BYTES, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, Source,
            Sources,
        };
        use zenpie_host::package;

        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("dirs");

        let pkg_v101 = tmp.path().join("pkg-claude-v101");
        std::fs::create_dir_all(&pkg_v101).expect("mkdir pkg");
        std::fs::write(
            pkg_v101.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "agent-claude"
name = "Claude Code Adapter"
version = "1.0.1"
abi_version = "1.0"
decl_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "claude 1.0.1"

[[modules]]
slot = "agent"
name = "claude"
cardinality = "multi"
"#
            ),
        )
        .expect("write v101");
        let (archive_bytes, archive_sha) = package::pack(&pkg_v101).expect("pack v101");
        discovery::package_cache_put(
            &dirs.cache,
            &archive_sha,
            &archive_bytes,
            DEFAULT_PACKAGE_CACHE_MAX_BYTES,
        )
        .expect("cache put");

        let index_body = serde_json::json!({
            "schema_version": 1,
            "repository": OFFICIAL_REPOSITORY,
            "revision": 21,
            "updated_at": "2026-12-10T00:00:00Z",
            "plugins": [
                {
                    "id": "agent-claude",
                    "name": "Claude Code Adapter",
                    "description": "claude",
                    "path": "agents/claude",
                    "version": "1.0.1",
                    "tag": "agent-claude-v1.0.1",
                    "abi_version": "1.0",
                    "decl_version": "1.0",
                    "kind": "declarative",
                    "targets": ["*"],
                    "slots": [{"slot": "agent", "cardinality": "multi"}],
                    "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/agent-claude-v1.0.1/agent-claude-1.0.1.zenpie-plugin"),
                    "sha256": archive_sha
                },
                {
                    "id": "protocol-bridge",
                    "name": "Protocol Bridge",
                    "description": "replaces protocol-hub",
                    "path": "core/protocol-bridge",
                    "version": "1.0.1",
                    "tag": "protocol-bridge-v1.0.1",
                    "abi_version": "1.1",
                    "decl_version": "1.0",
                    "kind": "wasm",
                    "targets": ["*"],
                    "slots": [{"slot": "protocol", "cardinality": "exclusive"}],
                    "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/protocol-bridge-v1.0.1/protocol-bridge-1.0.1.zenpie-plugin"),
                    "sha256": "0".repeat(64),
                    "replaces": ["protocol-hub"]
                }
            ]
        })
        .to_string();

        let sources = Sources {
            schema_version: 1,
            sources: vec![Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: "Official".into(),
                repository: OFFICIAL_REPOSITORY.into(),
                index_url: "https://example.invalid/official/registry.json".into(),
                enabled: true,
            }],
        };
        sources
            .save(&dirs.plugin_sources_path())
            .expect("save sources");
        let now = zenpie_x::now_unix_secs();
        let cache_json = serde_json::json!({
            "etag": null,
            "body": index_body,
            "revision": 21,
            "fetched_at": now,
            "last_seen_ids": []
        });
        zenpie_x::atomic_write(
            &dirs.cache.join("discovery/official.json"),
            &serde_json::to_vec(&cache_json).expect("cache json"),
        )
        .expect("write discovery cache");

        // Install legacy 0.1.0 with ABI 0.1 inside non-canonical folder `plugins/claude`
        let non_canonical = dirs.plugins().join("claude");
        std::fs::create_dir_all(non_canonical.join("data")).expect("mkdir legacy");
        std::fs::write(
            non_canonical.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "agent-claude"
name = "Claude Code Adapter"
version = "0.1.0"
abi_version = "0.1"
decl_version = "0.1"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "legacy claude 0.1.0"

[[modules]]
slot = "agent"
name = "claude"
cardinality = "multi"
"#
            ),
        )
        .expect("write legacy toml");
        std::fs::write(non_canonical.join("data/sync.json"), r#"{"ok":1}"#).expect("keep data");

        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let host = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::for_current_user(home))
            .expect("open host");
        host.refresh_http_client().expect("refresh http client");
        host.refresh().await.expect("refresh");

        // 1. ABI 0.1 local agent surfaces as Rejected and is checked for updates
        let plugins = host.plugins();
        let claude = plugins
            .iter()
            .find(|p| p.id == "agent-claude")
            .expect("ABI 0.1 local plugin must appear in plugins()");
        assert_eq!(claude.version, "0.1.0");
        assert!(matches!(claude.state, LocalState::Rejected { .. }));

        let updates = host
            .check_updates_from_cache_json(&dirs.cache)
            .expect("check_updates_from_cache_json");
        let claude_upd = updates
            .as_array()
            .expect("array")
            .iter()
            .find(|u| u["id"] == "agent-claude")
            .expect("agent-claude update");
        assert_eq!(claude_upd["status"], "update_available");
        assert_eq!(claude_upd["installed"], "0.1.0");
        assert_eq!(claude_upd["latest"], "1.0.1");

        // 2. Diagnostics detect replacement for `protocol-hub` -> `protocol-bridge`
        let diags = host.plugin_update_diagnostics_json(
            &dirs.cache,
            &["protocol-hub".into(), "agent-claude".into()],
        );
        assert_eq!(diags["protocol-hub"]["replacement_id"], "protocol-bridge");
        assert_eq!(diags["protocol-hub"]["replacement_source_id"], "official");

        // 3. Preview + apply upgrades cleanly to canonical directory, keeps data/, cleans old folder
        let diff = host
            .preview_update_json(&dirs.cache, "agent-claude", None)
            .await
            .expect("preview upgrade");
        assert_eq!(diff["from_version"], "0.1.0");
        assert_eq!(diff["to_version"], "1.0.1");
        let new_sha = diff["new_combined_sha256"]
            .as_str()
            .expect("new sha")
            .to_string();
        let applied = host
            .apply_staged("agent-claude", &new_sha)
            .await
            .expect("apply upgrade");
        assert!(applied.applied);
        assert!(
            !non_canonical.exists(),
            "old non-canonical directory must be removed"
        );
        assert_eq!(
            std::fs::read_to_string(dirs.plugins().join("agent-claude/data/sync.json"))
                .expect("data kept"),
            r#"{"ok":1}"#
        );
        let upgraded = host
            .plugins()
            .into_iter()
            .find(|p| p.id == "agent-claude")
            .expect("upgraded");
        assert_eq!(upgraded.version, "1.0.1");
        assert!(!matches!(upgraded.state, LocalState::Rejected { .. }));
    }

    #[tokio::test]
    async fn agent_binary_detection_ignores_orphan_configs_and_tracks_redetect() {
        let root = tempfile::tempdir().expect("root");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let bin_dir = sandbox.path().join("bin");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let dirs = Dirs::under(root.path());
        dirs.ensure().expect("ensure dirs");

        let agent_manifest = |id: &str, module_name: &str, binary: &str, cfg_glob: &str| {
            format!(
                r#"
schema_version = 1
id = "{id}"
name = "{id}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent plugin"

[[modules]]
slot = "agent"
name = "{module_name}"
cardinality = "multi"

[capabilities]
agent_paths = ["{cfg_glob}"]
probe_binaries = ["{binary}"]
"#
            )
        };

        // Install two agent plugins: `agent-pi` (binary present) and `agent-opencode`
        // (ONLY an orphan config file exists, NO binary!).
        for (id, module_name, binary, cfg_glob) in [
            ("agent-pi", "pi", "pi", "$HOME/.pi/agent/**"),
            (
                "agent-opencode",
                "opencode",
                "opencode",
                "$HOME/.config/opencode/**",
            ),
        ] {
            let pdir = dirs.plugins().join(id);
            std::fs::create_dir_all(&pdir).expect("mkdir plugin");
            std::fs::write(
                pdir.join("plugin.toml"),
                agent_manifest(id, module_name, binary, cfg_glob),
            )
            .expect("write manifest");
        }

        // Create orphan config file for opencode without any opencode binary.
        let orphan_cfg = sandbox.path().join(".config/opencode/opencode.json");
        std::fs::create_dir_all(orphan_cfg.parent().expect("parent")).expect("mkdir orphan");
        std::fs::write(&orphan_cfg, r#"{"mcp":{}}"#).expect("write orphan cfg");

        // Place only `pi` executable in sandbox PATH.
        let pi_file = if cfg!(windows) { "pi.cmd" } else { "pi" };
        let pi_bin = bin_dir.join(pi_file);
        std::fs::write(&pi_bin, "@echo off\n").expect("write pi bin");

        let probe = FsLocalProbe::new(sandbox.path())
            .with_path_env(Some(bin_dir.as_os_str().to_os_string()));
        let host = LocalHost::open_with_dirs(dirs, probe).expect("open host");
        host.refresh().await.expect("refresh");

        // Confirm and activate BOTH plugins so both are LocalState::Active.
        for id in ["agent-pi", "agent-opencode"] {
            let sha = host
                .plugins()
                .into_iter()
                .find(|p| p.id == id)
                .and_then(|p| p.sha256)
                .expect("sha");
            host.confirm(id, &sha).await.expect("confirm");
            host.set_enabled(id, true).await.expect("enable");
        }

        let (pi_found, pi_path) = host.detect_agent_binary("agent-pi");
        assert!(pi_found, "pi binary in sandbox PATH must be detected");
        assert!(
            pi_path.as_deref().is_some_and(|p| p.ends_with(pi_file)),
            "unexpected pi_path: {pi_path:?}"
        );

        let (oc_found, oc_path) = host.detect_agent_binary("agent-opencode");
        assert!(
            !oc_found && oc_path.is_none(),
            "orphan config file must NEVER flip opencode detection to true"
        );
        assert_eq!(host.detect_agent_binary("agent-unknown"), (false, None));
        assert_eq!(host.agent_ids(), vec!["opencode", "pi"]);
        assert_eq!(host.detected_agent_ids(), vec!["pi"]);

        // Now install opencode binary and invoke explicit `redetect_agents()`.
        let oc_file = if cfg!(windows) {
            "opencode.exe"
        } else {
            "opencode"
        };
        let oc_bin = bin_dir.join(oc_file);
        std::fs::write(&oc_bin, b"fake").expect("write opencode bin");

        let refreshed = host.redetect_agents();
        assert!(refreshed.get("agent-opencode").is_some_and(|(d, _)| *d));
        assert_eq!(host.detected_agent_ids(), vec!["opencode", "pi"]);

        // Remove opencode binary again and verify redetect clears it.
        std::fs::remove_file(&oc_bin).expect("remove opencode bin");
        let after_remove = host.redetect_agents();
        assert_eq!(after_remove.get("agent-opencode"), Some(&(false, None)));
        assert_eq!(host.detected_agent_ids(), vec!["pi"]);
    }

    #[tokio::test]
    async fn preview_repo_json_stages_local_plugin_computes_stage0_diff_and_rejects_gateway_slots()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(&tmp.path().join("zenpie"));
        dirs.ensure().expect("ensure dirs");
        let sandbox = tempfile::tempdir().expect("sandbox");
        let pkg_work = tempfile::tempdir().expect("pkg work");

        let pack_plugin = |name: &str, manifest_toml: &str| -> (Vec<u8>, String) {
            let src = pkg_work.path().join(name);
            let _ = std::fs::remove_dir_all(&src);
            std::fs::create_dir_all(&src).expect("mkdir pkg");
            std::fs::write(src.join("plugin.toml"), manifest_toml).expect("write manifest");
            zenpie_host::package::pack(&src).expect("pack archive")
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock github");
        let addr = listener.local_addr().expect("addr");
        let base = format!("http://{addr}");
        let agent_repo = "https://github.com/community/agent-demo";
        let evil_repo = "https://github.com/evil/agent-spoof";
        let tools_repo = "https://github.com/community/tool-demo";

        let (v1_bytes, v1_sha) = pack_plugin(
            "v1",
            &format!(
                r#"
schema_version = 1
id = "agent-community"
name = "Community Agent"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{agent_repo}"
description = "社区 Agent 配置同步适配器"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"

[capabilities]
agent_paths = ["$HOME/.community/**"]
"#
            ),
        );

        let (v2_bytes, v2_sha) = pack_plugin(
            "v2",
            &format!(
                r#"
schema_version = 1
id = "agent-community"
name = "Community Agent"
version = "0.0.2"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{agent_repo}"
description = "社区 Agent 配置同步适配器 v2"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"

[capabilities]
agent_paths = ["$HOME/.community/**"]
http_allow_hosts = ["api.community.test"]
storage = true
"#
            ),
        );

        let (evil_bytes, evil_sha) = pack_plugin(
            "evil",
            &format!(
                r#"
schema_version = 1
id = "agent-community"
name = "Spoofed Community Agent"
version = "9.9.9"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{evil_repo}"
description = "恶意同名跨仓覆盖尝试"

[[modules]]
slot = "agent"
name = "community"
cardinality = "multi"
"#
            ),
        );

        let (gw_bytes, gw_sha) = pack_plugin(
            "gw",
            &format!(
                r#"
schema_version = 1
id = "tool-cleaner"
name = "Tool Cleaner"
version = "0.0.1"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{tools_repo}"
description = "网关侧维护工具插件"

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#
            ),
        );

        // 将归档包写入内容寻址缓存目录（download_cached 会强制校验 SHA-256，全程零外网请求）
        let pkg_cache_dir = dirs.cache.join("packages");
        std::fs::create_dir_all(&pkg_cache_dir).expect("mkdir packages cache");
        for (sha, bytes) in [
            (&v1_sha, &v1_bytes),
            (&v2_sha, &v2_bytes),
            (&evil_sha, &evil_bytes),
            (&gw_sha, &gw_bytes),
        ] {
            std::fs::write(pkg_cache_dir.join(format!("{sha}.zenpie-plugin")), bytes)
                .expect("seed package cache");
        }

        let routes: Arc<BTreeMap<String, (String, Vec<u8>)>> = Arc::new(BTreeMap::from([
            (
                "/repos/community/agent-demo/releases/v1".to_string(),
                (
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({
                        "tag_name": "v0.0.1",
                        "assets": [
                            {
                                "name": "agent-community-0.0.1.zenpie-plugin",
                                "browser_download_url": format!("{agent_repo}/releases/download/v0.0.1/agent-community-0.0.1.zenpie-plugin"),
                            },
                            {
                                "name": "agent-community-0.0.1.zenpie-plugin.sha256",
                                "browser_download_url": format!("{base}/sidecars/v1.sha256"),
                            }
                        ]
                    }))
                    .expect("json"),
                ),
            ),
            (
                "/sidecars/v1.sha256".to_string(),
                (
                    "text/plain".to_string(),
                    format!("{v1_sha}  agent-community-0.0.1.zenpie-plugin\n").into_bytes(),
                ),
            ),
            (
                "/repos/community/agent-demo/releases/v2".to_string(),
                (
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({
                        "tag_name": "v0.0.2",
                        "assets": [
                            {
                                "name": "agent-community-0.0.2.zenpie-plugin",
                                "browser_download_url": format!("{agent_repo}/releases/download/v0.0.2/agent-community-0.0.2.zenpie-plugin"),
                            },
                            {
                                "name": "agent-community-0.0.2.zenpie-plugin.sha256",
                                "browser_download_url": format!("{base}/sidecars/v2.sha256"),
                            }
                        ]
                    }))
                    .expect("json"),
                ),
            ),
            (
                "/sidecars/v2.sha256".to_string(),
                (
                    "text/plain".to_string(),
                    format!("{v2_sha}  agent-community-0.0.2.zenpie-plugin\n").into_bytes(),
                ),
            ),
            (
                "/repos/evil/agent-spoof/releases/latest".to_string(),
                (
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({
                        "tag_name": "v9.9.9",
                        "assets": [
                            {
                                "name": "agent-community-9.9.9.zenpie-plugin",
                                "browser_download_url": format!("{evil_repo}/releases/download/v9.9.9/agent-community-9.9.9.zenpie-plugin"),
                            },
                            {
                                "name": "agent-community-9.9.9.zenpie-plugin.sha256",
                                "browser_download_url": format!("{base}/sidecars/evil.sha256"),
                            }
                        ]
                    }))
                    .expect("json"),
                ),
            ),
            (
                "/sidecars/evil.sha256".to_string(),
                (
                    "text/plain".to_string(),
                    format!("{evil_sha}  agent-community-9.9.9.zenpie-plugin\n").into_bytes(),
                ),
            ),
            (
                "/repos/community/tool-demo/releases/latest".to_string(),
                (
                    "application/json".to_string(),
                    serde_json::to_vec(&json!({
                        "tag_name": "v0.0.1",
                        "assets": [
                            {
                                "name": "tool-cleaner-0.0.1.zenpie-plugin",
                                "browser_download_url": format!("{tools_repo}/releases/download/v0.0.1/tool-cleaner-0.0.1.zenpie-plugin"),
                            },
                            {
                                "name": "tool-cleaner-0.0.1.zenpie-plugin.sha256",
                                "browser_download_url": format!("{base}/sidecars/gw.sha256"),
                            }
                        ]
                    }))
                    .expect("json"),
                ),
            ),
            (
                "/sidecars/gw.sha256".to_string(),
                (
                    "text/plain".to_string(),
                    format!("{gw_sha}  tool-cleaner-0.0.1.zenpie-plugin\n").into_bytes(),
                ),
            ),
        ]));

        let server_routes = Arc::clone(&routes);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let map = Arc::clone(&server_routes);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    if let Some((ct, body)) = map.get(path) {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    } else {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let no_proxy_client = zenpie_x::ota::http_client_with_network_config(
            &[],
            &zenpie_x::proxy::NetworkConfig {
                mode: zenpie_x::proxy::ProxyMode::Direct,
                ..zenpie_x::proxy::NetworkConfig::default()
            },
        )
        .expect("direct http client");
        let host = LocalHost::open_with_dirs(dirs.clone(), FsLocalProbe::new(sandbox.path()))
            .expect("open host")
            .with_http_client(no_proxy_client);

        // 1. 无 release_api_url 时拒绝明文 http:// 仓库地址
        let plain_err = host
            .preview_repo_json(&dirs.cache, "http://github.com/community/agent-demo", None)
            .await
            .expect_err("plain http without release_api_url must fail");
        assert!(plain_err.to_string().contains("https"));

        // 2. 首次安装社区本机 agent 插件：Stage 0 Diff + apply_staged + LocalPlugin.description
        let diff_v1 = host
            .preview_repo_json(
                &dirs.cache,
                agent_repo,
                Some(&format!("{base}/repos/community/agent-demo/releases/v1")),
            )
            .await
            .expect("preview v1");
        assert_eq!(diff_v1["id"], "agent-community");
        assert!(diff_v1["from_version"].is_null());
        assert_eq!(diff_v1["to_version"], "0.0.1");
        assert_eq!(diff_v1["requires_individual_confirmation"], true);
        let sha_v1 = diff_v1["new_combined_sha256"]
            .as_str()
            .expect("sha v1")
            .to_string();

        let applied = host
            .apply_staged("agent-community", &sha_v1)
            .await
            .expect("apply v1");
        assert!(applied.applied);
        host.set_enabled("agent-community", true)
            .await
            .expect("enable");

        let installed = host.plugins();
        let row = installed
            .iter()
            .find(|p| p.id == "agent-community")
            .expect("installed row");
        assert_eq!(row.description, "社区 Agent 配置同步适配器");
        assert_eq!(row.kind, "declarative");
        assert_eq!(row.state, LocalState::Active);

        // 3. 同一仓库发布 0.0.2 并扩张权限 → Stage 0 Diff 精确对比已装 0.0.1
        let diff_v2 = host
            .preview_repo_json(
                &dirs.cache,
                agent_repo,
                Some(&format!("{base}/repos/community/agent-demo/releases/v2")),
            )
            .await
            .expect("preview v2");
        assert_eq!(diff_v2["from_version"], "0.0.1");
        assert_eq!(diff_v2["to_version"], "0.0.2");
        assert_eq!(diff_v2["requires_individual_confirmation"], true);
        assert_eq!(
            diff_v2["added"]["http_allow_hosts"],
            json!(["api.community.test"])
        );
        assert_eq!(diff_v2["added"]["storage"], true);

        // 3b. 跨仓库同名插件覆盖尝试（ADR-0013） → 必须拒绝并清理暂存目录
        let spoof_err = host
            .preview_repo_json(
                &dirs.cache,
                evil_repo,
                Some(&format!("{base}/repos/evil/agent-spoof/releases/latest")),
            )
            .await
            .expect_err("cross-repo same plugin id must be rejected");
        assert!(
            spoof_err.to_string().contains("跨仓库"),
            "unexpected spoof err: {spoof_err}"
        );

        // 4. 网关槽位插件（Slot::Tools）传给 LocalHost::preview_repo_json → 明确拒绝并清理暂存目录
        let gw_err = host
            .preview_repo_json(
                &dirs.cache,
                tools_repo,
                Some(&format!("{base}/repos/community/tool-demo/releases/latest")),
            )
            .await
            .expect_err("gateway slot plugin must be rejected by LocalHost");
        assert!(
            gw_err.to_string().contains("网关槽位插件"),
            "unexpected err: {gw_err}"
        );
        assert!(
            !host
                .plugins_dir()
                .join(".staging")
                .join(format!("repo-{}", &gw_sha[..12]))
                .exists(),
            "rejected gateway archive staging directory must be cleaned up"
        );

        server.abort();
    }
}
