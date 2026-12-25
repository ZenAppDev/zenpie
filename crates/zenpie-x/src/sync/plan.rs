use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::SyncError;
use super::paths::canonical_json_bytes;
use crate::{atomic_write, load_json_or_quarantine};

pub const SYNC_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    SYNC_SCHEMA_VERSION
}
fn default_branch() -> String {
    "main".into()
}
fn default_true() -> bool {
    true
}
fn default_auto_fetch_mins() -> u32 {
    15
}
fn default_proxy() -> String {
    "inherit".into()
}
fn default_manifest_format() -> String {
    "zenpie-sync".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncConflictPolicy {
    #[default]
    LatestWins,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub sync_secrets: bool,
    #[serde(default)]
    pub sync_peers_template: bool,
    #[serde(default = "default_true")]
    pub sync_desktop_prefs: bool,
    #[serde(default = "default_true")]
    pub sync_agents_md: bool,
    #[serde(default = "default_auto_fetch_mins")]
    pub auto_fetch_interval_mins: u32,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    #[serde(default)]
    pub conflict_policy: SyncConflictPolicy,
    #[serde(default = "default_proxy")]
    pub proxy: String,
}

impl Default for SyncConfig {
    fn default() -> Self {
        let device_name = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("zenpie-{}", std::env::consts::OS));
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            enabled: false,
            remote_url: String::new(),
            branch: default_branch(),
            device_name,
            sync_secrets: false,
            sync_peers_template: false,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: default_auto_fetch_mins(),
            auto_sync: true,
            conflict_policy: SyncConflictPolicy::LatestWins,
            proxy: default_proxy(),
        }
    }
}

impl SyncConfig {
    pub fn load(path: &Path) -> Result<Self, SyncError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(SyncError::Io(e.to_string())),
        };
        let cfg: Self = toml_edit::de::from_str(&text)
            .map_err(|e| SyncError::Invalid(format!("解析 {} 失败：{e}", path.display())))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        self.validate()?;
        let text = toml_edit::ser::to_string_pretty(self)
            .map_err(|e| SyncError::Invalid(format!("序列化 sync.toml 失败：{e}")))?;
        atomic_write(path, text.as_bytes()).map_err(|e| SyncError::Io(e.to_string()))
    }

    pub fn validate(&self) -> Result<(), SyncError> {
        if self.schema_version != SYNC_SCHEMA_VERSION {
            return Err(SyncError::Invalid(format!(
                "不支持的 sync.toml schema_version {}",
                self.schema_version
            )));
        }
        if self.branch.trim().is_empty() || self.branch.contains("..") || self.branch.contains(' ')
        {
            return Err(SyncError::Invalid(format!(
                "非法的同步分支名 `{}`",
                self.branch
            )));
        }
        let url = self.remote_url.trim();
        if (url.starts_with("http://") || url.starts_with("https://"))
            && let Some((_, rest)) = url.split_once("://")
            && rest.split('/').next().is_some_and(|a| a.contains('@'))
        {
            return Err(SyncError::Invalid(
                "仓库地址严禁内联用户名或访问令牌，请在同步设置中单独填写 Token（保存于 .zenpie/data/sync-git.token）".into(),
            ));
        }
        Ok(())
    }
}

pub fn parse_repo_slug(raw: &str) -> Option<(String, String)> {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = t
        .strip_prefix("ssh://")
        .or_else(|| t.strip_prefix("https://"))
        .or_else(|| t.strip_prefix("http://"))
    {
        rest.split_once('/')?.1
    } else if let Some(rest) = t
        .strip_prefix("github.com/")
        .or_else(|| t.strip_prefix("www.github.com/"))
    {
        rest
    } else if let Some((_, rhs)) = t.split_once(':')
        && t.contains('@')
        && !t.contains("://")
    {
        rhs
    } else if !t.contains("://") && !t.contains('@') {
        t
    } else {
        return None;
    };
    let mut parts = path_part.trim_matches('/').split('/');
    let (owner, repo_raw) = (parts.next()?.trim(), parts.next()?.trim());
    if parts.next().is_some() {
        return None;
    }
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    let ok = |s: &str, extra: bool| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric() || b == b'-' || (extra && matches!(b, b'_' | b'.'))
            })
    };
    (ok(owner, false) && ok(repo, true)).then(|| (owner.to_string(), repo.to_string()))
}

pub fn format_repo_slug(owner: &str, repo: &str) -> Option<String> {
    let (o, r) = (
        owner.trim(),
        repo.trim().strip_suffix(".git").unwrap_or(repo.trim()),
    );
    let slug = match (o.is_empty(), r.is_empty()) {
        (true, true) => return None,
        (true, false) => parse_repo_slug(r),
        (false, true) => parse_repo_slug(o),
        (false, false) => parse_repo_slug(&format!("{o}/{r}")),
    };
    slug.map(|(po, pr)| format!("{po}/{pr}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_manifest_format")]
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_fingerprint: Option<String>,
    #[serde(default)]
    pub last_device: String,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_updated_at: BTreeMap<String, u64>,
}

impl Default for SyncManifest {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            format: default_manifest_format(),
            sync_key_fingerprint: None,
            last_device: String::new(),
            updated_at: 0,
            file_updated_at: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Clean,
    RemoteAhead,
    LocalAhead,
    Converged,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    KeepLocal,
    AcceptRemote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConflictEntry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    #[serde(default)]
    pub local_preview: String,
    #[serde(default)]
    pub remote_preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_remote_commit: Option<String>,
    #[serde(default)]
    pub base_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub local_file_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub local_file_updated_at: BTreeMap<String, u64>,
    #[serde(default)]
    pub pending_conflicts: Vec<ConflictEntry>,
    #[serde(default)]
    pub resolutions: BTreeMap<String, ConflictResolution>,
    #[serde(default)]
    pub local_path_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    #[serde(default)]
    pub pending_agent_active: Vec<String>,
    #[serde(default)]
    pub pending_sync_agents: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, serde_json::Value>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            last_synced_commit: None,
            last_synced_at: None,
            last_remote_commit: None,
            base_hashes: BTreeMap::new(),
            local_file_hashes: BTreeMap::new(),
            local_file_updated_at: BTreeMap::new(),
            pending_conflicts: Vec::new(),
            resolutions: BTreeMap::new(),
            local_path_overrides: BTreeMap::new(),
            pending_install_plugins: Vec::new(),
            pending_agent_active: Vec::new(),
            pending_sync_agents: Vec::new(),
            agents: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
struct LegacyAgentSyncState {
    #[serde(default)]
    agents: BTreeMap<String, serde_json::Value>,
}

impl SyncState {
    pub fn load(path: &Path) -> Self {
        load_json_or_quarantine::<Self>(path).0
    }

    pub fn merge_missing_agents(
        &mut self,
        legacy_agents: BTreeMap<String, serde_json::Value>,
    ) -> bool {
        let mut changed = false;
        for (id, record) in legacy_agents {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.agents.entry(id) {
                entry.insert(record);
                changed = true;
            }
        }
        changed
    }

    /// Read-only view of `state/sync-state.json` merged in memory with any missing
    /// legacy `state/agent-sync-state.json` agent records. Never writes, quarantines,
    /// or deletes files on disk; persistent migration is owned by `LocalHost`.
    pub fn load_readonly_with_legacy_agents(target: &Path, legacy: &Path) -> Self {
        let mut state = std::fs::read(target)
            .ok()
            .and_then(|bytes| crate::json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default();
        if target == legacy {
            return state;
        }
        if let Ok(bytes) = std::fs::read(legacy)
            && let Ok(legacy_state) = crate::json::from_slice::<LegacyAgentSyncState>(&bytes)
        {
            state.merge_missing_agents(legacy_state.agents);
        }
        state
    }

    /// One-shot migration of legacy `state/agent-sync-state.json` records into
    /// `state/sync-state.json`. Existing agent records and git-sync metadata in `target`
    /// take precedence; once persisted (or when no new records needed merging), `legacy`
    /// is removed so later rollbacks/disconnects cannot be resurrected on restart.
    pub fn load_migrating_legacy_agents(target: &Path, legacy: &Path) -> Self {
        if target == legacy {
            return Self::load(target);
        }
        let legacy_bytes = match std::fs::read(legacy) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::load(target),
            Err(e) => {
                tracing::warn!(
                    path = %legacy.display(),
                    error = %e,
                    "failed to read legacy agent sync state; skipping migration"
                );
                return Self::load(target);
            }
        };
        if let (Ok(canon_target), Ok(canon_legacy)) = (
            crate::canonicalize_clean(target),
            crate::canonicalize_clean(legacy),
        ) && canon_target == canon_legacy
        {
            return Self::load(target);
        }
        let legacy_state = match crate::json::from_slice::<LegacyAgentSyncState>(&legacy_bytes) {
            Ok(parsed) => parsed,
            Err(e) => {
                tracing::warn!(
                    path = %legacy.display(),
                    error = %e,
                    "failed to parse legacy agent sync state; skipping migration"
                );
                return Self::load(target);
            }
        };
        let mut state = Self::load(target);
        let changed = state.merge_missing_agents(legacy_state.agents);
        if changed && let Err(e) = Self::save_agents(target, state.agents.clone()) {
            tracing::warn!(
                target = %target.display(),
                legacy = %legacy.display(),
                error = %e,
                "failed to persist migrated agent sync state; preserving legacy file"
            );
            return state;
        }
        if let Err(e) = crate::remove_file_resilient(legacy) {
            tracing::warn!(
                path = %legacy.display(),
                error = %e,
                "migrated legacy agent sync state but failed to remove legacy file"
            );
        }
        state
    }

    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        let mut merged = self.clone();
        if path.is_file() {
            merged.agents = Self::load(path).agents;
        }
        let val = crate::json::to_value(&merged).map_err(|e| SyncError::Invalid(e.to_string()))?;
        atomic_write(path, &canonical_json_bytes(&val)).map_err(|e| SyncError::Io(e.to_string()))
    }

    pub fn save_agents(
        path: &Path,
        agents: BTreeMap<String, serde_json::Value>,
    ) -> Result<(), SyncError> {
        let mut state = Self::load(path);
        state.agents = agents;
        let val = crate::json::to_value(&state).map_err(|e| SyncError::Invalid(e.to_string()))?;
        atomic_write(path, &canonical_json_bytes(&val)).map_err(|e| SyncError::Io(e.to_string()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThreeWayPlan {
    pub statuses: BTreeMap<String, FileStatus>,
    pub remote_ahead: Vec<String>,
    pub local_ahead: Vec<String>,
    pub converged: Vec<String>,
    pub conflicts: Vec<ConflictEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "zenpie-sync-state-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_legacy_file_loads_target_without_writing() {
        let tmp = TempDir::new("missing");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert!(loaded.agents.is_empty());
        assert!(!target.exists());
    }

    #[test]
    fn migrates_missing_agents_preserving_target_and_git_sync_fields() {
        let tmp = TempDir::new("merge");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        let initial = SyncState {
            last_synced_commit: Some("abc123".into()),
            ..SyncState::default()
        };
        initial.save(&target).expect("save initial sync state");
        SyncState::save_agents(
            &target,
            BTreeMap::from([(
                "agent-claude".to_string(),
                serde_json::json!({ "last_snapshot_id": "snap-new" }),
            )]),
        )
        .expect("save target agents");

        std::fs::write(
            &legacy,
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-claude": { "last_snapshot_id": "snap-old" },
                    "agent-cursor": { "last_snapshot_id": "snap-cursor" }
                }
            })
            .to_string(),
        )
        .expect("write legacy file");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert_eq!(loaded.last_synced_commit.as_deref(), Some("abc123"));
        assert_eq!(
            loaded.agents.get("agent-claude"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-new" }))
        );
        assert_eq!(
            loaded.agents.get("agent-cursor"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-cursor" }))
        );
        assert!(!legacy.exists());

        let persisted = SyncState::load(&target);
        assert_eq!(persisted.last_synced_commit.as_deref(), Some("abc123"));
        assert_eq!(persisted.agents, loaded.agents);
    }

    #[test]
    fn migrates_when_target_does_not_exist_yet() {
        let tmp = TempDir::new("no-target");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        std::fs::write(
            &legacy,
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-opencode": { "last_snapshot_id": "snap-1" }
                }
            })
            .to_string(),
        )
        .expect("write legacy file");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert_eq!(
            loaded.agents.get("agent-opencode"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-1" }))
        );
        assert!(target.exists());
        assert!(!legacy.exists());
    }

    #[test]
    fn already_present_agents_remove_legacy_so_disconnect_sticks() {
        let tmp = TempDir::new("disconnect");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        SyncState::save_agents(
            &target,
            BTreeMap::from([(
                "agent-claude".to_string(),
                serde_json::json!({ "last_snapshot_id": "snap-new" }),
            )]),
        )
        .expect("save target agents");
        std::fs::write(
            &legacy,
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-claude": { "last_snapshot_id": "snap-old" }
                }
            })
            .to_string(),
        )
        .expect("write legacy file");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert_eq!(
            loaded.agents.get("agent-claude"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-new" }))
        );
        assert!(!legacy.exists());

        SyncState::save_agents(&target, BTreeMap::new()).expect("clear agents on disconnect");
        let reloaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert!(reloaded.agents.is_empty());
    }

    #[test]
    fn corrupt_legacy_file_is_skipped_without_failing_or_deleting() {
        let tmp = TempDir::new("corrupt-legacy");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        SyncState::save_agents(
            &target,
            BTreeMap::from([(
                "agent-claude".to_string(),
                serde_json::json!({ "last_snapshot_id": "snap-1" }),
            )]),
        )
        .expect("save target");
        std::fs::write(&legacy, "{ invalid json").expect("write corrupt legacy");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert_eq!(loaded.agents.len(), 1);
        assert!(legacy.exists());
    }

    #[test]
    fn empty_legacy_agents_removes_legacy_without_creating_target() {
        let tmp = TempDir::new("empty-legacy");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        std::fs::write(&legacy, r#"{"schema_version":1,"agents":{}}"#).expect("write empty legacy");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert!(loaded.agents.is_empty());
        assert!(!target.exists());
        assert!(!legacy.exists());
    }

    #[test]
    fn persist_failure_preserves_legacy_file() {
        let tmp = TempDir::new("persist-fail");
        let target = tmp.0.join("sync-state-dir");
        std::fs::create_dir_all(&target).expect("create blocking target dir");
        let legacy = tmp.0.join("agent-sync-state.json");

        std::fs::write(
            &legacy,
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-claude": { "last_snapshot_id": "snap-1" }
                }
            })
            .to_string(),
        )
        .expect("write legacy file");

        let loaded = SyncState::load_migrating_legacy_agents(&target, &legacy);
        assert_eq!(loaded.agents.len(), 1);
        assert!(legacy.exists());
    }

    #[test]
    fn same_target_and_legacy_path_preserves_file() {
        let tmp = TempDir::new("same-path");
        let target = tmp.0.join("sync-state.json");
        let mut target_agents = BTreeMap::new();
        target_agents.insert(
            "agent-claude".to_string(),
            serde_json::json!({ "last_snapshot_id": "snap-claude", "last_synced_at": 100 }),
        );
        SyncState::save_agents(&target, target_agents).expect("write target");

        let direct = SyncState::load_migrating_legacy_agents(&target, &target);
        assert_eq!(
            direct.agents.get("agent-claude"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-claude", "last_synced_at": 100 }))
        );
        assert!(target.exists());

        let alias = tmp.0.join(".").join("sync-state.json");
        let aliased = SyncState::load_migrating_legacy_agents(&target, &alias);
        assert_eq!(
            aliased.agents.get("agent-claude"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-claude", "last_synced_at": 100 }))
        );
        assert!(target.exists());
    }

    #[test]
    fn load_readonly_with_legacy_agents_merges_without_touching_disk() {
        let tmp = TempDir::new("readonly-legacy");
        let target = tmp.0.join("sync-state.json");
        let legacy = tmp.0.join("agent-sync-state.json");

        std::fs::write(
            &legacy,
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-claude": { "last_snapshot_id": "snap-legacy", "last_synced_at": 100 },
                    "agent-opencode": { "last_snapshot_id": "snap-opencode", "last_synced_at": 150 }
                }
            })
            .to_string(),
        )
        .expect("write legacy");

        // Legacy-only: merges in memory, creates no target file, keeps legacy intact.
        let legacy_only = SyncState::load_readonly_with_legacy_agents(&target, &legacy);
        assert_eq!(legacy_only.agents.len(), 2);
        assert!(!target.exists());
        assert!(legacy.exists());

        // Both present: target takes precedence, missing legacy agent merged, neither file mutated.
        let mut target_agents = BTreeMap::new();
        target_agents.insert(
            "agent-claude".to_string(),
            serde_json::json!({ "last_snapshot_id": "snap-target", "last_synced_at": 200 }),
        );
        SyncState::save_agents(&target, target_agents).expect("write target");
        let target_before = std::fs::read(&target).expect("read target before");

        let merged = SyncState::load_readonly_with_legacy_agents(&target, &legacy);
        assert_eq!(
            merged.agents.get("agent-claude"),
            Some(&serde_json::json!({ "last_snapshot_id": "snap-target", "last_synced_at": 200 }))
        );
        assert_eq!(
            merged.agents.get("agent-opencode"),
            Some(
                &serde_json::json!({ "last_snapshot_id": "snap-opencode", "last_synced_at": 150 })
            )
        );
        assert_eq!(
            std::fs::read(&target).expect("read target after"),
            target_before
        );
        assert!(legacy.exists());

        // Corrupt target: never quarantines target on disk and still exposes legacy agents.
        std::fs::write(&target, b"{broken json").expect("write corrupt target");
        let fallback = SyncState::load_readonly_with_legacy_agents(&target, &legacy);
        assert_eq!(fallback.agents.len(), 2);
        assert_eq!(
            std::fs::read(&target).expect("read corrupt target"),
            b"{broken json"
        );
        assert!(legacy.exists());
        let file_count = std::fs::read_dir(&tmp.0).expect("read dir").count();
        assert_eq!(
            file_count, 2,
            "read-only load must not create quarantine files"
        );
    }
}
