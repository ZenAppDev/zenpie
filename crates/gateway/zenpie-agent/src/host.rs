mod discovery_ops;
mod lifecycle;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use zenpie_host::bus::{CallContext, SlotBus};
use zenpie_host::discovery::{self, Staged};
use zenpie_host::loader::Loader;
use zenpie_host::wasm::{
    DirStorage, FsLocalProbe, HostServices, HttpPolicy, HttpTransport, ReqwestTransport,
    SettingsProvider, WasmRuntime,
};
use zenpie_host::{Candidate, HostPolicy, Manifest, Slot, TrustLedger, Version};
use zenpie_x::dirs::Dirs;
use zenpie_x::json::{Value, json};

use crate::skills_discovery::{self, RepositorySkills, Review, SearchPage};
use crate::skills_external::{
    self, AdoptExternalSkillRequest, AdoptExternalSkillResult, AgentSkillRoot, ExternalSkill,
    ExternalSkillDirs,
};
use crate::skills_library::LocalSettings;
use crate::sync::{
    KeychainRecord, KeychainStore, LauncherRollbackRecord, ShellWrapperStatus, SyncError,
    SyncExecutor, os_keychain,
};

pub(super) const ACTIVE_FILE: &str = "agent-active.json";
pub(super) const SNAPSHOT_DIR: &str = "agent-snapshots";
pub(super) const SETTINGS_FILE: &str = "agent-settings.json";

#[derive(Debug)]
#[non_exhaustive]
pub enum HostError {
    NotFound(String),
    NotReady { id: String, state: String },
    ConfirmMismatch,
    Plugin(String),
    InvalidPlan(String),
    Sync(SyncError),
    Skill(String),
    Io(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(v0) => write!(f, "插件 {v0} 不存在或不是本机 agent 插件"),
            Self::NotReady { id, state } => write!(f, "插件 {id} 未就绪：{state}"),
            Self::ConfirmMismatch => f.write_str("确认的摘要与当前插件不一致，请重新查看"),
            Self::Plugin(v0) => write!(f, "插件调用失败：{v0}"),
            Self::InvalidPlan(v0) => write!(f, "插件返回的 SyncPlan 无效：{v0}"),
            Self::Sync(v0) => std::fmt::Display::fmt(v0, f),
            Self::Skill(v0) => write!(f, "技能操作失败：{v0}"),
            Self::Io(v0) => write!(f, "IO 失败：{v0}"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<SyncError> for HostError {
    fn from(value: SyncError) -> Self {
        Self::Sync(value)
    }
}

pub(super) fn io(e: impl fmt::Display) -> HostError {
    HostError::Io(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LocalState {
    Active,
    Inactive,
    PendingConfirmation { reasons: Vec<String> },
    Rejected { reason: String },
    Failed { reason: String },
}

#[derive(Debug, Clone)]
pub struct LocalPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub kind: String,
    pub slots: Vec<String>,
    pub sha256: Option<String>,
    pub source: String,
    pub enabled: bool,
    pub pinned: bool,
    pub can_rollback: bool,
    pub ui_label: Option<String>,
    pub agent_paths: Vec<String>,
    pub capabilities: Value,
    pub icon_svg: Option<String>,
    pub state: LocalState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LocalApplyOutcome {
    pub applied: bool,
    pub id: String,
    pub version: String,
    pub rolled_back: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentSyncRecord {
    pub last_snapshot_id: String,
    pub last_synced_at: u64,
    #[serde(default)]
    pub managed_files_sha256: BTreeMap<String, String>,
    #[serde(default)]
    pub drift_detected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keychain: Vec<KeychainRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher_rollback: Option<LauncherRollbackRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub applied_fields: BTreeMap<String, String>,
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

pub struct LocalHost {
    pub(super) dirs: Dirs,
    pub(super) data_dir: PathBuf,
    pub(super) loader: Loader,
    pub(super) probe: FsLocalProbe,
    pub(super) executor: SyncExecutor,
    pub(super) ledger: Arc<Mutex<TrustLedger>>,
    pub(super) active: Mutex<BTreeSet<String>>,
    pub(super) records: Mutex<HashMap<String, Record>>,
    pub(super) agent_probe_paths: Mutex<HashMap<String, Vec<String>>>,
    pub(super) agent_detections: Mutex<HashMap<String, (bool, Option<String>)>>,
    pub(super) refresh_lock: tokio::sync::Mutex<()>,
    pub(super) settings: Arc<LocalSettings>,
    pub(super) plugin_transport: Arc<ReqwestTransport>,
    pub(super) http_policy: HttpPolicy,
    pub(super) saved_settings: Mutex<BTreeMap<String, BTreeMap<String, Value>>>,
    pub(super) settings_io_lock: Mutex<()>,
    pub(super) sync_state: Mutex<AgentSyncStateFile>,
    pub(super) http: RwLock<zenpie_x::http::Client>,
    pub(super) staged: Mutex<HashMap<String, Staged>>,
    pub(super) host_policy: HostPolicy,
}

impl fmt::Debug for LocalHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalHost")
            .field("data_dir", &self.data_dir)
            .field("plugins", &{
                let mut ids: Vec<String> = lock(&self.records).keys().cloned().collect();
                ids.sort();
                ids
            })
            .finish_non_exhaustive()
    }
}

impl LocalHost {
    pub fn open(data_dir: impl Into<PathBuf>, probe: FsLocalProbe) -> Result<Self, HostError> {
        let data_dir = data_dir.into();
        let dirs = Dirs {
            config: data_dir.clone(),
            data: data_dir.clone(),
            state: data_dir.clone(),
            cache: data_dir.join("cache"),
            logs: data_dir.join("logs"),
            runtime: data_dir.join("run"),
        };
        let ledger = TrustLedger::load_file(&dirs.trust_ledger_path()).map_err(HostError::Io)?;
        Self::open_with_dirs_and_ledger(dirs, probe, Arc::new(Mutex::new(ledger)))
    }

    pub fn open_for_current_user_with_ledger(
        dirs: Dirs,
        ledger: Arc<Mutex<TrustLedger>>,
    ) -> Result<Self, HostError> {
        let home =
            zenpie_x::dirs::home_dir().ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        Ok(
            Self::open_with_dirs_and_ledger(dirs, FsLocalProbe::for_current_user(home), ledger)?
                .with_keychain(os_keychain()),
        )
    }

    fn open_with_dirs_and_ledger(
        dirs: Dirs,
        probe: FsLocalProbe,
        ledger: Arc<Mutex<TrustLedger>>,
    ) -> Result<Self, HostError> {
        let data_dir = dirs.data.clone();
        let probe = probe.with_skills_dir(data_dir.join("skills"));
        let active: BTreeSet<String> = std::fs::read(data_dir.join(ACTIVE_FILE))
            .ok()
            .and_then(|b| zenpie_x::json::from_slice(&b).ok())
            .unwrap_or_default();
        let settings = Arc::new(LocalSettings::new(data_dir.clone()));
        let mut saved: BTreeMap<String, BTreeMap<String, Value>> =
            std::fs::read(data_dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|b| zenpie_x::json::from_slice(&b).ok())
                .unwrap_or_default();
        saved.retain(|plugin, _| !plugin.trim().is_empty());
        for (plugin, modules) in &saved {
            for (module, value) in modules {
                settings.memory.set(plugin, module, value.clone());
            }
        }
        let disk_sync = zenpie_x::sync::SyncState::load(&dirs.sync_state_path());
        let agents = disk_sync
            .agents
            .into_iter()
            .filter_map(|(k, v)| zenpie_x::json::from_value(v).ok().map(|rec| (k, rec)))
            .collect();
        let sync_state = AgentSyncStateFile {
            schema_version: 1,
            agents,
        };
        let host_policy = HostPolicy::default();
        let staged: HashMap<String, Staged> =
            discovery::load_valid_staged(&dirs.state, &host_policy)
                .into_iter()
                .collect();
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
        let loader = Loader::new(WasmRuntime::default(), Arc::new(SlotBus::new()), services)
            .with_metadata_cache(dirs.cache.join("agent-plugin-metadata.json"));
        let http = build_agent_http_client(net_cfg.as_ref())?;
        let host = Self {
            plugin_transport,
            http_policy,
            probe: probe.clone(),
            executor: SyncExecutor::new(probe, data_dir.join(SNAPSHOT_DIR))
                .with_skills_root(data_dir.join("skills")),
            dirs,
            data_dir,
            loader,
            ledger,
            active: Mutex::new(active),
            records: Mutex::new(HashMap::new()),
            agent_probe_paths: Mutex::new(HashMap::new()),
            agent_detections: Mutex::new(HashMap::new()),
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

    pub(super) fn http_client(&self) -> zenpie_x::http::Client {
        self.http
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn reload_http_client(&self) {
        let net_cfg = zenpie_x::proxy::load_network_config(&self.dirs).ok();
        if let Ok(client) = build_agent_http_client(net_cfg.as_ref()) {
            *self.http.write().unwrap_or_else(PoisonError::into_inner) = client;
        }
        let plugin_net = zenpie_core::net::NetConfig {
            network: net_cfg,
            ..zenpie_core::net::NetConfig::default()
        };
        if let Ok(next_plugin) =
            zenpie_core::net::plugin_http_client(&plugin_net, !self.http_policy.allow_private_ip)
        {
            self.plugin_transport.swap_client(next_plugin);
        }
    }

    #[must_use]
    pub fn with_keychain(mut self, keychain: Option<Arc<dyn KeychainStore>>) -> Self {
        self.executor = self.executor.with_keychain(keychain);
        self
    }

    pub fn inspect_shell_wrapper_status(
        &self,
        plugin_id: &str,
        agent_id: &str,
    ) -> ShellWrapperStatus {
        let (capability_granted, probe_binaries) = {
            let records = lock(&self.records);
            records
                .get(plugin_id)
                .and_then(|r| {
                    r.candidate
                        .as_ref()
                        .map(|c| &c.manifest)
                        .or(r.rejected_manifest.as_ref())
                })
                .map(|m| {
                    (
                        m.capabilities.shell_wrapper,
                        m.capabilities.probe_binaries.clone(),
                    )
                })
                .unwrap_or_default()
        };
        let Ok(home) = self.executor.probe_home_dir() else {
            return ShellWrapperStatus {
                capability_granted,
                probe_binaries,
                ..ShellWrapperStatus::default()
            };
        };
        crate::sync::shell_wrapper::inspect_shell_wrapper(
            &home,
            &self.dirs.agent_launchers_path(),
            agent_id,
            capability_granted,
            probe_binaries,
        )
    }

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
            next.retain(|pid, _| !pid.trim().is_empty());
            next.entry(plugin_id.to_string())
                .or_default()
                .insert(module_id.to_string(), value.clone());
            let bytes = zenpie_x::json::to_vec_pretty(&next).map_err(io)?;
            (next, bytes)
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(SETTINGS_FILE), &bytes)
            .map_err(io)?;
        *lock(&self.saved_settings) = next;
        self.settings.memory.set(plugin_id, module_id, value);
        Ok(())
    }

    pub fn reload_settings_from_disk(&self) {
        let _io_guard = lock(&self.settings_io_lock);
        let mut saved: BTreeMap<String, BTreeMap<String, Value>> =
            std::fs::read(self.data_dir.join(SETTINGS_FILE))
                .ok()
                .and_then(|b| zenpie_x::json::from_slice(&b).ok())
                .unwrap_or_default();
        saved.retain(|plugin, _| !plugin.trim().is_empty());
        self.settings.memory.replace_all(&saved);
        *lock(&self.saved_settings) = saved;
    }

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

    async fn search_skills_inner(
        &self,
        query: &str,
        cache_only: bool,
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
                    "cache_only": cache_only,
                    "force": force,
                    "now_unix_secs": zenpie_x::now_unix_secs(),
                }),
            )
            .await?;
        skills_discovery::parse_plugin_search_page(raw)
    }

    pub async fn search_skills(
        &self,
        query: &str,
        force: bool,
    ) -> Result<Option<SearchPage>, HostError> {
        self.search_skills_inner(query, false, force).await
    }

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

    pub async fn review_skill(
        &self,
        repository: &RepositorySkills,
        path: &str,
    ) -> Result<Review, HostError> {
        let http = self.http_client();
        skills_discovery::review(&http, repository, path).await
    }

    /// Which public checkers warn about skills of a public repository, by the skill's name.
    pub async fn skill_warnings(
        &self,
        repository: &RepositorySkills,
        skills: &[String],
    ) -> BTreeMap<String, Vec<String>> {
        crate::skills_audit::warnings(&self.http_client(), &repository.owner_repo(), skills).await
    }

    /// What skills of a repository say they are for, by their paths.
    pub async fn skill_summaries(
        &self,
        repository: &RepositorySkills,
        paths: &[String],
    ) -> BTreeMap<String, String> {
        crate::skills_discovery::summaries(&self.http_client(), repository, paths).await
    }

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

    pub(crate) fn skills_settings_root(&self) -> PathBuf {
        self.settings.skills_root()
    }

    pub(crate) fn locked_skills_for_plugin(
        &self,
        plugin: &str,
    ) -> Result<Vec<crate::skills_library::LockedSkillInfo>, HostError> {
        self.settings.locked_skills_for_plugin(plugin)
    }

    pub(crate) fn update_locked_skill(
        &self,
        plugin: &str,
        id: &str,
        review: &Review,
    ) -> Result<bool, HostError> {
        self.settings.update_locked_skill(plugin, id, review)
    }

    pub(crate) fn promote_local_skill_to_locked(
        &self,
        plugin: &str,
        id: &str,
        local_rel_path: &str,
        review: &Review,
        assignment: zenpie_decl::Assignment,
    ) -> Result<(), HostError> {
        self.settings
            .promote_local_to_locked(plugin, id, local_rel_path, review, assignment)?;
        let mut current = self.settings(plugin, "default");
        if let Some(arr) = current.get_mut("skills").and_then(Value::as_array_mut) {
            arr.retain(|entry| {
                !entry
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|old| old.eq_ignore_ascii_case(id))
            });
        }
        self.set_settings(plugin, "default", current)
    }

    pub async fn update_skills_safe(
        &self,
    ) -> Result<zenpie_api::SkillsSafeUpdateResponse, HostError> {
        crate::skills_update::update_skills_safe(self).await
    }

    fn skills_settings_plugin_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(pid) = self.installed_skills_plugin() {
            ids.push(pid);
        }
        for pid in self.existing_skills_settings_plugins() {
            if !ids.contains(&pid) {
                ids.push(pid);
            }
        }
        ids
    }

    pub fn delete_skill(&self, id: &str) -> Result<bool, HostError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let plugin_ids = self.skills_settings_plugin_ids();
        let stored_rel_path = plugin_ids.iter().find_map(|pid| {
            self.settings(pid, "default")
                .get("skills")
                .and_then(Value::as_array)?
                .iter()
                .find(|item| {
                    item.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case(trimmed))
                })
                .and_then(|item| item.get("path").and_then(Value::as_str))
                .map(str::to_string)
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
                    changed |= arr.len() != before;
                }
            }
            if changed {
                self.set_settings(&pid, "default", settings)?;
                removed = true;
            }
        }
        Ok(removed)
    }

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
            .and_then(|p| p.parent().map(zenpie_x::strip_verbatim_prefix))
            .or_else(zenpie_x::dirs::home_dir)
            .ok_or_else(|| HostError::Io("未找到用户目录".into()))?;
        let config_dir = self
            .probe
            .resolve_for_write(&caps, "$CONFIG_DIR/.zenpie-config-probe")
            .ok()
            .and_then(|p| p.parent().map(zenpie_x::strip_verbatim_prefix));
        Ok((home, config_dir))
    }

    fn installed_skills_plugin(&self) -> Option<String> {
        if let Some(active) = self.active_skills_plugin() {
            return Some(active);
        }
        {
            let records = lock(&self.records);
            if let Some(id) = records
                .iter()
                .filter(|(_, r)| {
                    r.candidate
                        .as_ref()
                        .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
                })
                .map(|(id, _)| id)
                .min()
                .cloned()
            {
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
                if pid.trim().is_empty() {
                    return None;
                }
                let def = mods.get("default")?;
                (def.get("skills").is_some_and(Value::is_array)
                    || def.get("assignments").is_some_and(Value::is_array))
                .then(|| pid.clone())
            })
            .collect()
    }

    fn registered_external_skill_ids(&self) -> Result<BTreeSet<String>, HostError> {
        let candidates = self.skills_settings_plugin_ids();
        if candidates.is_empty() {
            return self.settings.registered_ids("_");
        }
        let mut merged = BTreeSet::new();
        for pid in candidates {
            merged.extend(self.settings.registered_ids(&pid)?);
        }
        Ok(merged)
    }

    fn external_skill_context(
        &self,
    ) -> Result<(PathBuf, Option<PathBuf>, Vec<AgentSkillRoot>), HostError> {
        let (home_dir, config_dir) = self.resolve_external_skill_dirs()?;
        let agent_roots = self.derive_agent_skill_roots(&home_dir, config_dir.as_deref());
        Ok((home_dir, config_dir, agent_roots))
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
                let mut manifests: Vec<Manifest> = records
                    .values()
                    .filter_map(|r| {
                        r.candidate
                            .as_ref()
                            .map(|c| c.manifest.clone())
                            .or_else(|| r.rejected_manifest.clone())
                    })
                    .collect();
                zenpie_x::sort::sort_by(&mut manifests, |a, b| a.id.cmp(&b.id));
                manifests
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

    pub fn scan_external_skills(&self) -> Result<Vec<ExternalSkill>, HostError> {
        let (home_dir, _, agent_roots) = self.external_skill_context()?;
        let registered = self.registered_external_skill_ids()?;
        skills_external::scan_external_skills_with_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            &registered,
        )
    }

    pub fn adopt_external_skill(
        &self,
        req: AdoptExternalSkillRequest,
    ) -> Result<AdoptExternalSkillResult, HostError> {
        let (home_dir, config_dir, agent_roots) = self.external_skill_context()?;
        let plugin_id = self.resolve_skills_plugin_for_adopt()?;
        let registered = self.registered_external_skill_ids()?;
        let dirs = ExternalSkillDirs {
            home_dir: &home_dir,
            config_dir: config_dir.as_deref(),
            data_dir: &self.data_dir,
            agent_roots: &agent_roots,
        };
        let adopted_from_logical = skills_external::sanitize_adopted_from(&req.source_path, &dirs);
        let git_repository = skills_external::detect_github_repository(&req.source_path);
        skills_external::adopt_external_skill_with(
            &dirs,
            &req,
            &registered,
            |id| self.settings.is_remote_locked(id),
            |id, name, description, managed_rel_path, assignment| {
                let current = self.settings(&plugin_id, "default");
                let updated = skills_external::upsert_adopted_skill_settings(
                    current,
                    &skills_external::AdoptedSkillRecord {
                        id,
                        name,
                        description,
                        managed_rel_path,
                        adopted_from_logical: &adopted_from_logical,
                        git_repository: git_repository.as_deref(),
                        assignment,
                    },
                )?;
                self.set_settings(&plugin_id, "default", updated)
            },
        )
    }

    pub fn import_skill_files(
        &self,
        req: zenpie_api::ImportSkillFilesRequest,
    ) -> Result<AdoptExternalSkillResult, HostError> {
        let plugin_id = self.resolve_skills_plugin_for_adopt()?;
        let registered = self.registered_external_skill_ids()?;
        skills_external::import_skill_files_with(
            &self.data_dir,
            &req,
            &registered,
            |id| self.settings.is_remote_locked(id),
            |id, name, description, managed_rel_path, assignment| {
                let current = self.settings(&plugin_id, "default");
                let updated = skills_external::upsert_adopted_skill_settings(
                    current,
                    &skills_external::AdoptedSkillRecord {
                        id,
                        name,
                        description,
                        managed_rel_path,
                        adopted_from_logical: "local-import",
                        git_repository: None,
                        assignment,
                    },
                )?;
                self.set_settings(&plugin_id, "default", updated)
            },
        )
    }

    pub fn remove_broken_external_link(&self, path: &Path) -> Result<(), HostError> {
        let (home_dir, _, agent_roots) = self.external_skill_context()?;
        skills_external::remove_broken_external_link_under_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            path,
        )
    }

    pub fn remove_invalid_local_skill(&self, path: &Path) -> Result<(), HostError> {
        let registered = self.registered_external_skill_ids()?;
        skills_external::remove_invalid_local_skill_under(&self.data_dir, &registered, path)
    }

    pub fn remove_external_skill(&self, paths: &[PathBuf]) -> Result<usize, HostError> {
        let (home_dir, _, agent_roots) = self.external_skill_context()?;
        let registered = self.registered_external_skill_ids()?;
        skills_external::remove_external_skill_under_roots(
            &home_dir,
            &self.data_dir,
            &agent_roots,
            &registered,
            paths,
        )
    }

    pub fn active_skills_plugin(&self) -> Option<String> {
        lock(&self.records)
            .iter()
            .filter(|(_, r)| {
                r.state == LocalState::Active
                    && r.candidate
                        .as_ref()
                        .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == Slot::Skills))
            })
            .map(|(id, _)| id)
            .min()
            .cloned()
    }

    pub fn skills_hub(&self) -> Option<String> {
        self.active_skills_plugin()
    }

    pub(super) async fn call_plugin_json(
        &self,
        plugin_id: &str,
        interface: &str,
        function: &str,
        args: Value,
    ) -> Result<Value, HostError> {
        let plugin = self
            .loader
            .plugin(plugin_id)
            .await
            .map_err(|e| HostError::Plugin(e.to_string()))?;
        let bytes = zenpie_x::json::to_vec(&args).map_err(io)?;
        plugin
            .call(&CallContext::host(), interface, function, bytes)
            .await
            .map_err(|e| HostError::Plugin(e.into_plugin_error().to_string()))?
            .into_result()
            .map_err(|e| HostError::Plugin(e.to_string()))
    }

    pub async fn call_skills(&self, function: &str, args: Value) -> Result<Value, HostError> {
        let id = self.require_active_skills_plugin()?;
        self.call_plugin_json(&id, Slot::Skills.wit_interface(), function, args)
            .await
    }

    pub async fn ui_call(
        &self,
        plugin_id: &str,
        method: &str,
        args: Value,
    ) -> Result<Value, HostError> {
        if !["describe", "render-view", "invoke-action"].contains(&method) {
            return Err(HostError::Plugin(format!("未知界面方法 `{method}`")));
        }
        self.call_plugin_json(plugin_id, "ui-decl", method, args)
            .await
    }

    pub(super) fn persist_active(
        &self,
        mutate: impl FnOnce(&mut BTreeSet<String>) -> bool,
    ) -> Result<(), HostError> {
        let mut active = lock(&self.active);
        if !mutate(&mut active) {
            return Ok(());
        }
        let bytes = zenpie_x::json::to_vec_pretty(&*active).map_err(io)?;
        zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes).map_err(io)
    }

    pub(super) fn persist_ledger(
        &self,
        mutate: &mut dyn FnMut(&mut TrustLedger) -> bool,
    ) -> Result<(), HostError> {
        let mut ledger = lock(&self.ledger);
        let updated =
            TrustLedger::mutate_file(&self.dirs.trust_ledger_path(), mutate).map_err(io)?;
        *ledger = updated;
        Ok(())
    }

    pub(super) fn persist_sync_state(
        &self,
        mutate: impl FnOnce(&mut AgentSyncStateFile) -> bool,
    ) -> Result<(), HostError> {
        let mut state = lock(&self.sync_state);
        if !mutate(&mut state) {
            return Ok(());
        }
        let agents_json: BTreeMap<String, Value> = state
            .agents
            .iter()
            .map(|(k, v)| {
                zenpie_x::json::to_value(v)
                    .map(|val| (k.clone(), val))
                    .map_err(io)
            })
            .collect::<Result<_, _>>()?;
        zenpie_x::sync::SyncState::save_agents(&self.dirs.sync_state_path(), agents_json)
            .map_err(io)
    }

    pub(super) fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }
}

fn build_agent_http_client(
    net_cfg: Option<&zenpie_x::proxy::NetworkConfig>,
) -> Result<zenpie_x::http::Client, HostError> {
    if let Some(cfg) = net_cfg
        && let Ok(client) = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            network: Some(cfg.clone()),
            max_redirects: 10,
            ..zenpie_core::net::NetConfig::default()
        })
    {
        return Ok(client);
    }
    zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        max_redirects: 10,
        ..zenpie_core::net::NetConfig::default()
    })
    .map_err(io)
}
