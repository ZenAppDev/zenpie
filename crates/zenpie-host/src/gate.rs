use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Capabilities, Cardinality, Manifest, PluginKind, Slot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub manifest: Manifest,
    pub sha256: String,
    pub source: String,
}

impl Candidate {
    pub fn id(&self) -> &str {
        &self.manifest.id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    pub id: String,
    pub version: String,
    pub source: String,
    pub sha256: String,
    pub kind: PluginKind,
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl TrustRecord {
    pub fn of(candidate: &Candidate) -> Self {
        Self {
            id: candidate.manifest.id.clone(),
            version: candidate.manifest.version.clone(),
            source: candidate.source.clone(),
            sha256: candidate.sha256.clone(),
            kind: candidate.manifest.kind,
            capabilities: candidate.manifest.capabilities.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustLedger {
    #[serde(default)]
    plugins: BTreeMap<String, TrustRecord>,
}

impl TrustLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: &str) -> Option<&TrustRecord> {
        self.plugins.get(id)
    }

    pub fn confirm(&mut self, candidate: &Candidate) {
        self.plugins
            .insert(candidate.manifest.id.clone(), TrustRecord::of(candidate));
    }

    pub fn restore(&mut self, record: TrustRecord) {
        self.plugins.insert(record.id.clone(), record);
    }

    pub fn revoke(&mut self, id: &str) -> Option<TrustRecord> {
        self.plugins.remove(id)
    }

    pub fn evaluate(&self, candidate: &Candidate) -> Vec<PendingReason> {
        let Some(trusted) = self.plugins.get(candidate.id()) else {
            return vec![PendingReason::FirstInstall];
        };
        let mut reasons = Vec::new();
        if trusted.sha256 != candidate.sha256 {
            reasons.push(PendingReason::HashChanged {
                trusted: trusted.sha256.clone(),
                actual: candidate.sha256.clone(),
            });
        }
        if trusted.source != candidate.source {
            reasons.push(PendingReason::SourceChanged {
                trusted: trusted.source.clone(),
                actual: candidate.source.clone(),
            });
        }
        if !trusted.kind.is_dylib() && candidate.manifest.kind.is_dylib() {
            reasons.push(PendingReason::KindEscalated { from: trusted.kind });
        }
        let added = CapabilityDelta::added(&trusted.capabilities, &candidate.manifest.capabilities);
        if !added.is_empty() {
            reasons.push(PendingReason::CapabilitiesExpanded(added));
        }
        reasons
    }

    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml_edit::de::from_str(text).map_err(|e| e.to_string())
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml_edit::ser::to_string_pretty(self).map_err(|e| e.to_string())
    }

    pub fn load_file(path: &std::path::Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn mutate_file(
        path: &std::path::Path,
        mutate: impl FnOnce(&mut Self) -> bool,
    ) -> Result<Self, String> {
        let mut ledger = Self::load_file(path)?;
        if !mutate(&mut ledger) {
            return Ok(ledger);
        }
        let text = ledger.to_toml()?;
        zenpie_x::atomic_write_restricted(path, text.as_bytes()).map_err(|e| e.to_string())?;
        Ok(ledger)
    }

    pub fn merge_missing_from(&mut self, other: Self) -> bool {
        let mut changed = false;
        for (id, record) in other.plugins {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.plugins.entry(id) {
                entry.insert(record);
                changed = true;
            }
        }
        changed
    }

    /// One-shot migration from a legacy ledger file (such as `agent-trust-ledger.toml`)
    /// into `target`. Existing entries in `target` take precedence; once merged (or when
    /// all legacy entries are already present), `legacy` is removed so later revocations
    /// cannot be resurrected on restart. Corrupt or unreadable legacy files are logged
    /// and skipped without blocking startup.
    pub fn load_file_migrating_legacy(
        target: &std::path::Path,
        legacy: &std::path::Path,
    ) -> Result<Self, String> {
        if target == legacy {
            return Self::load_file(target);
        }
        let legacy_text = match std::fs::read_to_string(legacy) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::load_file(target),
            Err(e) => {
                tracing::warn!(
                    path = %legacy.display(),
                    error = %e,
                    "failed to read legacy trust ledger; skipping migration"
                );
                return Self::load_file(target);
            }
        };
        if let (Ok(canon_target), Ok(canon_legacy)) = (
            zenpie_x::canonicalize_clean(target),
            zenpie_x::canonicalize_clean(legacy),
        ) && canon_target == canon_legacy
        {
            return Self::load_file(target);
        }
        let legacy_ledger = match Self::from_toml(&legacy_text) {
            Ok(ledger) => ledger,
            Err(e) => {
                tracing::warn!(
                    path = %legacy.display(),
                    error = %e,
                    "failed to parse legacy trust ledger; skipping migration"
                );
                return Self::load_file(target);
            }
        };
        let merged = Self::mutate_file(target, |ledger| ledger.merge_missing_from(legacy_ledger))?;
        if let Err(e) = zenpie_x::remove_file_resilient(legacy) {
            tracing::warn!(
                path = %legacy.display(),
                error = %e,
                "merged legacy trust ledger but failed to remove legacy file"
            );
        }
        Ok(merged)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PendingReason {
    FirstInstall,
    HashChanged { trusted: String, actual: String },
    SourceChanged { trusted: String, actual: String },
    KindEscalated { from: PluginKind },
    CapabilitiesExpanded(CapabilityDelta),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapabilityDelta {
    pub http_allow_hosts: Vec<String>,
    pub allow_private_network: bool,
    pub allow_local_http: bool,
    pub mcp_stdio: bool,
    pub use_slots: Vec<Slot>,
    pub storage: bool,
    pub agent_paths: Vec<String>,
    pub local_import_paths: Vec<String>,
    pub probe_binaries: Vec<String>,
    pub shell_wrapper: bool,
}

impl CapabilityDelta {
    pub fn added(trusted: &Capabilities, actual: &Capabilities) -> Self {
        fn new_items<T: Ord + Clone>(old: &[T], new: &[T]) -> Vec<T> {
            let old: BTreeSet<&T> = old.iter().collect();
            let fresh: BTreeSet<&T> = new.iter().filter(|x| !old.contains(x)).collect();
            fresh.into_iter().cloned().collect()
        }
        Self {
            http_allow_hosts: new_items(&trusted.http_allow_hosts, &actual.http_allow_hosts),
            allow_private_network: actual.allow_private_network && !trusted.allow_private_network,
            allow_local_http: actual.allow_local_http && !trusted.allow_local_http,
            mcp_stdio: actual.mcp_stdio && !trusted.mcp_stdio,
            use_slots: new_items(&trusted.use_slots, &actual.use_slots),
            storage: actual.storage && !trusted.storage,
            agent_paths: new_items(&trusted.agent_paths, &actual.agent_paths),
            local_import_paths: new_items(&trusted.local_import_paths, &actual.local_import_paths),
            probe_binaries: new_items(&trusted.probe_binaries, &actual.probe_binaries),
            shell_wrapper: actual.shell_wrapper && !trusted.shell_wrapper,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.http_allow_hosts.is_empty()
            && !self.allow_private_network
            && !self.allow_local_http
            && !self.mcp_stdio
            && self.use_slots.is_empty()
            && !self.storage
            && self.agent_paths.is_empty()
            && self.local_import_paths.is_empty()
            && self.probe_binaries.is_empty()
            && !self.shell_wrapper
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidVersion(pub String);

impl std::fmt::Display for InvalidVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` 不是合法的版本号", self.0)
    }
}

impl std::error::Error for InvalidVersion {}

impl FromStr for Version {
    type Err = InvalidVersion;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidVersion(s.to_string());
        let core = s.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() > 3 {
            return Err(invalid());
        }
        let mut nums = [0u64; 3];
        for (slot, part) in nums.iter_mut().zip(&parts) {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            *slot = part.parse().map_err(|_| invalid())?;
        }
        Ok(Self::new(nums[0], nums[1], nums[2]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GateRejection {
    DuplicatePluginId,
    HostTooOld { required: Version, actual: Version },
    InvalidMinHostVersion { value: String },
    ExclusiveSlotConflict { slot: Slot, plugins: Vec<String> },
}

impl std::fmt::Display for GateRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicatePluginId => f.write_str("插件 id 在多个目录中重复出现"),
            Self::HostTooOld { required, actual } => {
                write!(f, "需要宿主版本 >= {required}，当前是 {actual}")
            }
            Self::InvalidMinHostVersion { value } => {
                write!(f, "min_host_version `{value}` 不是合法的版本号")
            }
            Self::ExclusiveSlotConflict { slot, plugins } => write!(
                f,
                "独占槽位 `{}` 同时启用了多个插件：{}",
                slot.as_str(),
                plugins.join("、")
            ),
        }
    }
}

impl std::error::Error for GateRejection {}

impl GateRejection {
    pub const fn code(&self) -> &'static str {
        match self {
            GateRejection::DuplicatePluginId => "duplicate_plugin_id",
            GateRejection::HostTooOld { .. } => "host_too_old",
            GateRejection::InvalidMinHostVersion { .. } => "invalid_min_host_version",
            GateRejection::ExclusiveSlotConflict { .. } => "exclusive_slot_conflict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    Ready,
    Inactive,
    PendingConfirmation(Vec<PendingReason>),
    Rejected(GateRejection),
}

impl GateOutcome {
    pub fn is_ready(&self) -> bool {
        matches!(self, GateOutcome::Ready)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEntry {
    pub id: String,
    pub outcome: GateOutcome,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateReport {
    pub entries: Vec<GateEntry>,
    pub missing_active: Vec<String>,
}

impl GateReport {
    pub fn outcome(&self, id: &str) -> Option<&GateOutcome> {
        self.entries.iter().find(|e| e.id == id).map(|e| &e.outcome)
    }

    pub fn ready_ids(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(|e| e.outcome.is_ready())
            .map(|e| e.id.as_str())
    }
}

pub fn gate(
    candidates: &[Candidate],
    active: &BTreeSet<String>,
    ledger: &TrustLedger,
    host_version: Version,
) -> GateReport {
    let mut id_count: BTreeMap<&str, usize> = BTreeMap::new();
    for candidate in candidates {
        *id_count.entry(candidate.id()).or_default() += 1;
    }

    let mut claims: BTreeMap<Slot, BTreeSet<&str>> = BTreeMap::new();
    for candidate in candidates {
        let id = candidate.id();
        if !active.contains(id) || id_count.get(id).copied() != Some(1) {
            continue;
        }
        for module in &candidate.manifest.modules {
            if module.slot.cardinality() == Cardinality::Exclusive {
                claims.entry(module.slot).or_default().insert(id);
            }
        }
    }
    let conflicts: BTreeMap<Slot, Vec<String>> = claims
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(slot, ids)| (slot, ids.into_iter().map(str::to_string).collect()))
        .collect();

    let entries = candidates
        .iter()
        .map(|candidate| GateEntry {
            id: candidate.id().to_string(),
            outcome: decide(
                candidate,
                &id_count,
                &conflicts,
                active,
                ledger,
                host_version,
            ),
        })
        .collect();

    let installed: BTreeSet<&str> = candidates.iter().map(Candidate::id).collect();
    let missing_active = active
        .iter()
        .filter(|id| !installed.contains(id.as_str()))
        .cloned()
        .collect();

    GateReport {
        entries,
        missing_active,
    }
}

fn decide(
    candidate: &Candidate,
    id_count: &BTreeMap<&str, usize>,
    conflicts: &BTreeMap<Slot, Vec<String>>,
    active: &BTreeSet<String>,
    ledger: &TrustLedger,
    host_version: Version,
) -> GateOutcome {
    let id = candidate.id();
    if id_count.get(id).copied().unwrap_or_default() > 1 {
        return GateOutcome::Rejected(GateRejection::DuplicatePluginId);
    }
    if let Some(min) = &candidate.manifest.min_host_version {
        match min.parse::<Version>() {
            Err(_) => {
                return GateOutcome::Rejected(GateRejection::InvalidMinHostVersion {
                    value: min.clone(),
                });
            }
            Ok(required) if required > host_version => {
                return GateOutcome::Rejected(GateRejection::HostTooOld {
                    required,
                    actual: host_version,
                });
            }
            Ok(_) => {}
        }
    }
    if !active.contains(id) {
        return GateOutcome::Inactive;
    }
    if let Some((slot, plugins)) = conflicts
        .iter()
        .find(|(_, plugins)| plugins.iter().any(|p| p == id))
    {
        return GateOutcome::Rejected(GateRejection::ExclusiveSlotConflict {
            slot: *slot,
            plugins: plugins.clone(),
        });
    }
    let reasons = ledger.evaluate(candidate);
    if reasons.is_empty() {
        GateOutcome::Ready
    } else {
        GateOutcome::PendingConfirmation(reasons)
    }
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
                "zenpie-trust-ledger-test-{tag}-{}-{seq}",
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

    fn record(id: &str, sha256: &str) -> TrustRecord {
        TrustRecord {
            id: id.to_string(),
            version: "0.0.1".to_string(),
            source: "https://github.com/ZenAppDev/zenpie-plugins@r52".to_string(),
            sha256: sha256.to_string(),
            kind: PluginKind::Wasm,
            capabilities: Capabilities::default(),
        }
    }

    fn write_ledger(path: &std::path::Path, records: &[TrustRecord]) {
        let mut ledger = TrustLedger::new();
        for rec in records {
            ledger.restore(rec.clone());
        }
        let text = ledger.to_toml().expect("serialize ledger");
        std::fs::write(path, text).expect("write ledger");
    }

    #[test]
    fn missing_legacy_file_loads_target_without_writing() {
        let tmp = TempDir::new("missing");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        let loaded =
            TrustLedger::load_file_migrating_legacy(&target, &legacy).expect("load without legacy");
        assert!(loaded.plugins.is_empty());
        assert!(!target.exists());
    }

    #[test]
    fn migrates_missing_records_preserving_target_and_removing_legacy() {
        let tmp = TempDir::new("merge");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        write_ledger(
            &target,
            &[
                record("mcp-hub", "sha-mcp"),
                record("skills-hub", "sha-new"),
            ],
        );
        write_ledger(
            &legacy,
            &[
                record("skills-hub", "sha-old"),
                record("agent-claude", "sha-claude"),
            ],
        );

        let loaded = TrustLedger::load_file_migrating_legacy(&target, &legacy)
            .expect("migrate legacy ledger");
        assert_eq!(
            loaded.get("mcp-hub").map(|r| r.sha256.as_str()),
            Some("sha-mcp")
        );
        assert_eq!(
            loaded.get("skills-hub").map(|r| r.sha256.as_str()),
            Some("sha-new")
        );
        assert_eq!(
            loaded.get("agent-claude").map(|r| r.sha256.as_str()),
            Some("sha-claude")
        );
        assert!(!legacy.exists());

        let persisted = TrustLedger::load_file(&target).expect("reload persisted target");
        assert_eq!(persisted, loaded);
    }

    #[test]
    fn migrates_when_target_does_not_exist_yet() {
        let tmp = TempDir::new("no-target");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        write_ledger(&legacy, &[record("skills-hub", "sha-skills")]);

        let loaded = TrustLedger::load_file_migrating_legacy(&target, &legacy)
            .expect("migrate into new target");
        assert_eq!(
            loaded.get("skills-hub").map(|r| r.sha256.as_str()),
            Some("sha-skills")
        );
        assert!(target.exists());
        assert!(!legacy.exists());
    }

    #[test]
    fn already_present_records_still_delete_legacy_so_revocation_sticks() {
        let tmp = TempDir::new("revoke");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        write_ledger(&target, &[record("agent-claude", "sha-new")]);
        write_ledger(&legacy, &[record("agent-claude", "sha-old")]);

        let loaded =
            TrustLedger::load_file_migrating_legacy(&target, &legacy).expect("dedup legacy ledger");
        assert_eq!(
            loaded.get("agent-claude").map(|r| r.sha256.as_str()),
            Some("sha-new")
        );
        assert!(!legacy.exists());

        let after_revoke =
            TrustLedger::mutate_file(&target, |l| l.revoke("agent-claude").is_some())
                .expect("revoke plugin");
        assert!(after_revoke.get("agent-claude").is_none());

        let reloaded =
            TrustLedger::load_file_migrating_legacy(&target, &legacy).expect("reload after revoke");
        assert!(reloaded.get("agent-claude").is_none());
    }

    #[test]
    fn corrupt_legacy_file_is_skipped_without_failing_or_deleting() {
        let tmp = TempDir::new("corrupt-legacy");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        write_ledger(&target, &[record("mcp-hub", "sha-mcp")]);
        std::fs::write(&legacy, "not valid = [toml").expect("write corrupt legacy");

        let loaded =
            TrustLedger::load_file_migrating_legacy(&target, &legacy).expect("skip corrupt legacy");
        assert_eq!(
            loaded.get("mcp-hub").map(|r| r.sha256.as_str()),
            Some("sha-mcp")
        );
        assert!(legacy.exists());
    }

    #[test]
    fn corrupt_target_file_returns_err_and_preserves_legacy() {
        let tmp = TempDir::new("corrupt-target");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");

        std::fs::write(&target, "broken = [toml").expect("write corrupt target");
        write_ledger(&legacy, &[record("skills-hub", "sha-skills")]);

        assert!(TrustLedger::load_file_migrating_legacy(&target, &legacy).is_err());
        assert!(legacy.exists());
    }

    #[test]
    fn same_target_and_legacy_path_preserves_file() {
        let tmp = TempDir::new("same-path");
        let target = tmp.0.join("trust-ledger.toml");
        write_ledger(&target, &[record("mcp-hub", "sha-mcp")]);

        let direct =
            TrustLedger::load_file_migrating_legacy(&target, &target).expect("same direct path");
        assert_eq!(
            direct.get("mcp-hub").map(|r| r.sha256.as_str()),
            Some("sha-mcp")
        );
        assert!(target.exists());

        let alias = tmp.0.join(".").join("trust-ledger.toml");
        let aliased =
            TrustLedger::load_file_migrating_legacy(&target, &alias).expect("same canonical path");
        assert_eq!(
            aliased.get("mcp-hub").map(|r| r.sha256.as_str()),
            Some("sha-mcp")
        );
        assert!(target.exists());
    }

    #[test]
    fn empty_legacy_file_is_removed_without_creating_target() {
        let tmp = TempDir::new("empty-legacy");
        let target = tmp.0.join("trust-ledger.toml");
        let legacy = tmp.0.join("agent-trust-ledger.toml");
        std::fs::write(&legacy, "").expect("write empty legacy");

        let loaded =
            TrustLedger::load_file_migrating_legacy(&target, &legacy).expect("migrate empty");
        assert!(loaded.plugins.is_empty());
        assert!(!target.exists());
        assert!(!legacy.exists());
    }
}
