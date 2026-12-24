use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{HostPolicy, Manifest, PluginKind, Version, digest_dir};

use super::{
    DiscoveryError, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, PluginReleaseVersion, RegistryEntry,
    RegistryIndex, Source, Sources, check_plugin_id, io, normalize_repository, repositories_match,
};

const AUTO_UPDATE_STATE_SCHEMA_VERSION: u32 = 1;
const LOCAL_PLUGINS_REV_FILE: &str = ".local-rev";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub repository: String,
    pub installed_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_sha256: Option<String>,
    pub combined_sha256: String,
    #[serde(default)]
    pub pinned: bool,
    pub origin_kind: String,
}

fn state_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("plugin-state").join(format!("{id}.json"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AutoUpdateEntryKind {
    ManualReview,
    Failed {
        attempts: u32,
        retry_after_unix: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AutoUpdateEntry {
    version: String,
    #[serde(flatten)]
    kind: AutoUpdateEntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AutoUpdateStateFile {
    #[serde(default = "auto_update_schema_version")]
    schema_version: u32,
    #[serde(default)]
    entries: BTreeMap<String, AutoUpdateEntry>,
}

fn auto_update_schema_version() -> u32 {
    AUTO_UPDATE_STATE_SCHEMA_VERSION
}

impl Default for AutoUpdateStateFile {
    fn default() -> Self {
        Self {
            schema_version: AUTO_UPDATE_STATE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

fn auto_update_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins").join("auto-update-state.json")
}

fn load_auto_update_state(data_dir: &Path) -> AutoUpdateStateFile {
    std::fs::read(auto_update_state_path(data_dir))
        .ok()
        .and_then(|raw| zenpie_x::json::from_slice::<AutoUpdateStateFile>(&raw).ok())
        .filter(|doc| doc.schema_version == AUTO_UPDATE_STATE_SCHEMA_VERSION)
        .unwrap_or_default()
}

fn save_auto_update_state(data_dir: &Path, doc: &AutoUpdateStateFile) {
    let path = auto_update_state_path(data_dir);
    if doc.entries.is_empty() {
        let _ = zenpie_x::remove_if_exists(&path);
    } else if let Ok(bytes) = zenpie_x::json::to_vec_pretty(doc) {
        let _ = zenpie_x::atomic_write(&path, &bytes);
    }
}

fn update_auto_entry(
    data_dir: &Path,
    id: &str,
    version: &str,
    kind_fn: impl FnOnce(Option<&AutoUpdateEntry>) -> AutoUpdateEntryKind,
) {
    if check_plugin_id(id).is_err() || version.trim().is_empty() {
        return;
    }
    let mut doc = load_auto_update_state(data_dir);
    let kind = kind_fn(doc.entries.get(id));
    doc.entries.insert(
        id.to_string(),
        AutoUpdateEntry {
            version: version.to_string(),
            kind,
        },
    );
    save_auto_update_state(data_dir, &doc);
}

fn failure_backoff_secs(attempts: u32) -> u64 {
    match attempts {
        0 | 1 => 15 * 60,
        2 => 60 * 60,
        3 => 4 * 60 * 60,
        _ => 24 * 60 * 60,
    }
}

impl InstallState {
    pub fn load(data_dir: &Path, id: &str) -> Option<Self> {
        check_plugin_id(id).ok()?;
        zenpie_x::json::from_slice(&std::fs::read(state_path(data_dir, id)).ok()?).ok()
    }

    pub fn save(&self, data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        zenpie_x::atomic_write(
            &state_path(data_dir, id),
            &zenpie_x::json::to_vec_pretty(self).map_err(io)?,
        )
        .map_err(io)
    }

    pub fn remove(data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        zenpie_x::remove_if_exists(&state_path(data_dir, id)).map_err(io)
    }

    pub fn source_label(&self) -> String {
        match &self.installed_tag {
            Some(t) => format!("{}@{t}", self.repository),
            None => self.repository.clone(),
        }
    }

    pub fn is_official_registry(&self) -> bool {
        self.origin_kind == "registry"
            && self.source_id.as_deref() == Some(OFFICIAL_SOURCE_ID)
            && (normalize_repository(&self.repository).is_empty()
                || repositories_match(&self.repository, OFFICIAL_REPOSITORY))
    }

    pub fn is_official_source_label(source: &str) -> bool {
        let trimmed = source.trim();
        trimmed.eq_ignore_ascii_case(OFFICIAL_SOURCE_ID)
            || repositories_match(
                trimmed.split('@').next().unwrap_or(trimmed),
                OFFICIAL_REPOSITORY,
            )
    }

    pub fn is_official_installed(data_dir: &Path, id: &str, fallback_source: &str) -> bool {
        Self::load(data_dir, id).map_or_else(
            || Self::is_official_source_label(fallback_source),
            |st| st.is_official_registry(),
        )
    }

    pub fn read_local_rev(plugins_dir: &Path) -> u64 {
        std::fs::read_to_string(plugins_dir.join(LOCAL_PLUGINS_REV_FILE))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    pub fn bump_local_rev(plugins_dir: &Path) -> u64 {
        let next = Self::read_local_rev(plugins_dir).saturating_add(1);
        let _ = zenpie_x::atomic_write(
            &plugins_dir.join(LOCAL_PLUGINS_REV_FILE),
            next.to_string().as_bytes(),
        );
        next
    }

    pub fn is_auto_update_suppressed(
        data_dir: &Path,
        id: &str,
        latest_version: &str,
        now: u64,
    ) -> bool {
        load_auto_update_state(data_dir)
            .entries
            .get(id)
            .filter(|e| e.version == latest_version)
            .is_some_and(|e| match e.kind {
                AutoUpdateEntryKind::ManualReview => true,
                AutoUpdateEntryKind::Failed {
                    retry_after_unix, ..
                } => now < retry_after_unix,
            })
    }

    pub fn record_auto_update_manual_review(data_dir: &Path, id: &str, version: &str) {
        update_auto_entry(data_dir, id, version, |_| AutoUpdateEntryKind::ManualReview);
    }

    pub fn record_auto_update_failure(data_dir: &Path, id: &str, version: &str, now: u64) {
        update_auto_entry(data_dir, id, version, |prev| {
            let attempts = match prev {
                Some(AutoUpdateEntry {
                    version: pv,
                    kind: AutoUpdateEntryKind::Failed { attempts, .. },
                }) if pv == version => attempts.saturating_add(1),
                _ => 1,
            };
            AutoUpdateEntryKind::Failed {
                attempts,
                retry_after_unix: now.saturating_add(failure_backoff_secs(attempts)),
            }
        });
    }

    pub fn clear_auto_update_suppression(data_dir: &Path, id: &str) {
        let mut doc = load_auto_update_state(data_dir);
        if doc.entries.remove(id).is_some() {
            save_auto_update_state(data_dir, &doc);
        }
    }
}

fn check_release_compat(
    abi_version: &str,
    min_host_version: Option<&str>,
    kind: PluginKind,
    targets: &[String],
    host_version: Version,
    policy: &HostPolicy,
) -> Result<(), String> {
    if !crate::version_supported(abi_version, crate::SUPPORTED_ABI_VERSIONS) {
        return Err(format!(
            "需要 ABI {abi_version}，宿主支持 {}",
            crate::SUPPORTED_ABI_VERSIONS.join(" / ")
        ));
    }
    if let Some(min) = min_host_version {
        let need: Version = min
            .parse()
            .map_err(|_| format!("min_host_version {min} 不合法"))?;
        if need > host_version {
            return Err(format!("需要 ZenPie >= {min}"));
        }
    }
    if kind == PluginKind::RustDylib {
        if !policy.allow_dylib_plugins {
            return Err("当前宿主策略不允许原生动态库插件".into());
        }
        let triple = current_target();
        if !targets.iter().any(|t| t == triple || t == "*") {
            return Err(format!("未发布 {triple} 的原生库"));
        }
    }
    Ok(())
}

pub fn compatibility(
    entry: &RegistryEntry,
    host_version: Version,
    policy: &HostPolicy,
) -> Result<(), String> {
    check_release_compat(
        &entry.abi_version,
        entry.min_host_version.as_deref(),
        entry.kind,
        &entry.targets,
        host_version,
        policy,
    )
}

pub fn release_compatibility(
    rel: &PluginReleaseVersion,
    host_version: Version,
    policy: &HostPolicy,
) -> Result<(), String> {
    check_release_compat(
        &rel.abi_version,
        rel.min_host_version.as_deref(),
        rel.kind,
        &rel.targets,
        host_version,
        policy,
    )
}

pub fn current_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", _) => "x86_64-apple-darwin",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", _) => "x86_64-pc-windows-msvc",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        _ => "x86_64-unknown-linux-gnu",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovered {
    pub source_id: String,
    pub entry: RegistryEntry,
    pub installed: bool,
    pub new_in_registry: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incompatible: Option<String>,
}

pub fn discover(
    source_id: &str,
    index: &RegistryIndex,
    installed: &BTreeSet<String>,
    last_seen: &BTreeSet<String>,
    host_version: Version,
    policy: &HostPolicy,
) -> Vec<Discovered> {
    index
        .plugins
        .iter()
        .map(|e| {
            let is_installed = installed.contains(&e.id);
            Discovered {
                source_id: source_id.to_string(),
                entry: e.clone(),
                installed: is_installed,
                new_in_registry: !is_installed
                    && !last_seen.contains(&e.id)
                    && e.deprecated.is_none(),
                incompatible: compatibility(e, host_version, policy).err(),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UpdateStatus {
    UpToDate {
        id: String,
        installed: String,
    },
    UpdateAvailable {
        id: String,
        installed: String,
        latest: String,
        summary: Option<String>,
        changelog_url: Option<String>,
    },
    UpdateIncompatible {
        id: String,
        installed: String,
        latest: String,
        reason: String,
    },
    Pinned {
        id: String,
        installed: String,
    },
    LocalOnly {
        id: String,
    },
    SourceUnavailable {
        id: String,
        reason: String,
    },
    Rejected {
        id: String,
        reason: String,
    },
}

fn find_matching_index<'a>(
    id: &str,
    repository: &str,
    indexes: &'a BTreeMap<String, RegistryIndex>,
) -> Option<&'a RegistryIndex> {
    let matches = |idx: &RegistryIndex| {
        repositories_match(&idx.repository, repository) && idx.get(id).is_some()
    };
    indexes
        .get(OFFICIAL_SOURCE_ID)
        .filter(|i| matches(i))
        .or_else(|| indexes.values().find(|i| matches(i)))
}

fn find_matching_source<'a>(repository: &str, sources: &'a Sources) -> Option<&'a Source> {
    let matches = |s: &Source| s.enabled && repositories_match(&s.repository, repository);
    sources
        .get(OFFICIAL_SOURCE_ID)
        .filter(|s| matches(s))
        .or_else(|| sources.sources.iter().find(|s| matches(s)))
}

fn load_manifest_in_dir(dir: &Path) -> Option<Manifest> {
    let path = dir.join("plugin.toml");
    path.is_file()
        .then(|| Manifest::parse(&std::fs::read_to_string(path).ok()?).ok())
        .flatten()
}

pub fn find_installed_plugins(plugins_dir: &Path) -> BTreeMap<String, (PathBuf, Manifest)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(plugins_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('.'))
        })
        .collect();
    dirs.sort();
    let is_named = |dir: &Path, id: &str| dir.file_name().and_then(|n| n.to_str()) == Some(id);
    let mut out: BTreeMap<String, (PathBuf, Manifest)> = BTreeMap::new();
    for dir in dirs {
        let Some(manifest) = load_manifest_in_dir(&dir).filter(|m| check_plugin_id(&m.id).is_ok())
        else {
            continue;
        };
        let keep_old = out.get(&manifest.id).is_some_and(|(existing, _)| {
            is_named(existing, &manifest.id) || !is_named(&dir, &manifest.id)
        });
        if !keep_old {
            out.insert(manifest.id.clone(), (dir, manifest));
        }
    }
    out
}

pub fn find_installed_plugin_dir(plugins_dir: &Path, id: &str) -> Option<(PathBuf, Manifest)> {
    check_plugin_id(id).ok()?;
    let canonical = plugins_dir.join(id);
    if let Some(m) = load_manifest_in_dir(&canonical).filter(|m| m.id == id) {
        return Some((canonical, m));
    }
    find_installed_plugins(plugins_dir).remove(id)
}

pub fn matching_registry_source_for_local<'a>(
    manifest: &Manifest,
    state: Option<&InstallState>,
    sources: &'a Sources,
    indexes: &BTreeMap<String, RegistryIndex>,
) -> Option<&'a Source> {
    if state.is_some_and(|st| st.origin_kind == "registry") {
        return None;
    }
    let src = find_matching_source(&manifest.repository, sources)?;
    let index = indexes.get(&src.id)?;
    (repositories_match(&index.repository, &src.repository) && index.get(&manifest.id).is_some())
        .then_some(src)
}

pub fn rebind_installed_to_registry(
    plugins_dir: &Path,
    data_dir: &Path,
    id: &str,
    sources: &Sources,
) -> Result<InstallState, DiscoveryError> {
    check_plugin_id(id)?;
    let (dir, manifest) = find_installed_plugin_dir(plugins_dir, id)
        .ok_or_else(|| DiscoveryError::State(format!("未找到已安装插件 {id}")))?;
    let src = find_matching_source(&manifest.repository, sources).ok_or_else(|| {
        DiscoveryError::State(format!(
            "插件 {id} 声明的仓库未匹配任何已启用的订阅源，无法切换为订阅源更新"
        ))
    })?;
    let prev = InstallState::load(data_dir, id);
    let next = InstallState {
        source_id: Some(src.id.clone()),
        repository: src.repository.clone(),
        installed_version: manifest.version.clone(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256: digest_dir(&dir, &manifest)
            .ok()
            .or_else(|| prev.as_ref().map(|p| p.combined_sha256.clone()))
            .unwrap_or_default(),
        pinned: prev.is_some_and(|p| p.pinned),
        origin_kind: "registry".into(),
    };
    next.save(data_dir, id)?;
    Ok(next)
}

pub fn find_replacement_entry<'a>(
    old_id: &str,
    indexes: &'a BTreeMap<String, RegistryIndex>,
) -> Option<(&'a str, &'a RegistryEntry)> {
    let find_in = |idx: &'a RegistryIndex| {
        idx.plugins
            .iter()
            .find(|p| p.replaces.iter().any(|r| r == old_id))
    };
    if let Some(e) = indexes.get(OFFICIAL_SOURCE_ID).and_then(find_in) {
        return Some((OFFICIAL_SOURCE_ID, e));
    }
    indexes
        .iter()
        .find_map(|(sid, idx)| find_in(idx).map(|e| (sid.as_str(), e)))
}

pub fn resolve_installed_source_id(
    manifest: &Manifest,
    state: Option<&InstallState>,
    sources: &Sources,
) -> Result<String, DiscoveryError> {
    let Some(st) = state else {
        return find_matching_source(&manifest.repository, sources)
            .map(|s| s.id.clone())
            .ok_or_else(|| {
                DiscoveryError::State(format!(
                    "插件 {} 没有安装来源记录，且其声明仓库未匹配任何已启用的订阅源，不能从索引更新",
                    manifest.id
                ))
            });
    };
    if st.origin_kind == "repo_release" {
        if !repositories_match(&st.repository, &manifest.repository) {
            return Err(DiscoveryError::Mismatch(format!(
                "插件 {} 的安装仓库 {} 与清单仓库 {} 不一致",
                manifest.id, st.repository, manifest.repository
            )));
        }
        return find_matching_source(&st.repository, sources)
            .map(|s| s.id.clone())
            .ok_or_else(|| {
                DiscoveryError::State(format!(
                    "插件 {} 来自独立仓库，未匹配已启用的同源订阅源，不能从索引更新",
                    manifest.id
                ))
            });
    }
    if st.origin_kind != "registry" {
        return Err(DiscoveryError::State(format!(
            "插件 {} 是本地安装，不能从索引更新",
            manifest.id
        )));
    }
    let sid = st.source_id.as_deref().ok_or_else(|| {
        DiscoveryError::State(format!("插件 {} 是本地安装，不能从索引更新", manifest.id))
    })?;
    if let Some(src) = sources.get(sid)
        && !normalize_repository(&st.repository).is_empty()
        && !repositories_match(&src.repository, &st.repository)
    {
        return Err(DiscoveryError::Mismatch(format!(
            "订阅源 {sid} 的仓库 {} 与插件 {} 的安装记录 {} 不一致",
            src.repository, manifest.id, st.repository
        )));
    }
    Ok(sid.to_string())
}

pub fn check_update(
    manifest: &Manifest,
    state: Option<&InstallState>,
    indexes: &BTreeMap<String, RegistryIndex>,
    host_version: Version,
    policy: &HostPolicy,
) -> UpdateStatus {
    check_update_with_enabled_sources(
        manifest,
        state,
        indexes,
        &BTreeSet::new(),
        host_version,
        policy,
    )
}

fn resolve_update_entry<'a>(
    manifest: &Manifest,
    state: Option<&InstallState>,
    indexes: &'a BTreeMap<String, RegistryIndex>,
    enabled_sources: &BTreeSet<String>,
) -> Result<&'a RegistryEntry, UpdateStatus> {
    let id = manifest.id.clone();
    let local_only = || UpdateStatus::LocalOnly { id: id.clone() };
    let unavail = |reason: &str| UpdateStatus::SourceUnavailable {
        id: id.clone(),
        reason: reason.into(),
    };
    let Some(st) = state else {
        return find_matching_index(&id, &manifest.repository, indexes)
            .and_then(|idx| idx.get(&id))
            .ok_or_else(local_only);
    };
    if st.origin_kind == "repo_release" {
        if st.pinned {
            return Err(UpdateStatus::Pinned {
                id,
                installed: manifest.version.clone(),
            });
        }
        return if repositories_match(&st.repository, &manifest.repository) {
            find_matching_index(&id, &st.repository, indexes)
                .and_then(|idx| idx.get(&id))
                .ok_or_else(local_only)
        } else {
            Err(local_only())
        };
    }
    if st.origin_kind != "registry" {
        return Err(local_only());
    }
    if st.pinned {
        return Err(UpdateStatus::Pinned {
            id,
            installed: manifest.version.clone(),
        });
    }
    let Some(source_id) = st.source_id.as_deref() else {
        return Err(unavail("来源订阅源不可用"));
    };
    let Some(index) = indexes.get(source_id) else {
        return Err(if enabled_sources.contains(source_id) {
            UpdateStatus::UpToDate {
                id,
                installed: manifest.version.clone(),
            }
        } else {
            unavail("来源订阅源不可用")
        });
    };
    if !normalize_repository(&st.repository).is_empty()
        && !repositories_match(&index.repository, &st.repository)
    {
        return Err(unavail("来源订阅源仓库与安装记录不一致"));
    }
    index
        .get(&id)
        .ok_or_else(|| unavail("来源索引中已没有该插件"))
}

pub fn check_update_with_enabled_sources(
    manifest: &Manifest,
    state: Option<&InstallState>,
    indexes: &BTreeMap<String, RegistryIndex>,
    enabled_sources: &BTreeSet<String>,
    host_version: Version,
    policy: &HostPolicy,
) -> UpdateStatus {
    let entry = match resolve_update_entry(manifest, state, indexes, enabled_sources) {
        Ok(e) => e,
        Err(status) => return status,
    };
    let (id, installed) = (manifest.id.clone(), manifest.version.clone());
    let (Ok(cur), Ok(latest)) = (
        installed.parse::<Version>(),
        entry.version.parse::<Version>(),
    ) else {
        return UpdateStatus::Rejected {
            id,
            reason: "版本号不是合法 SemVer".into(),
        };
    };
    if latest <= cur {
        return UpdateStatus::UpToDate { id, installed };
    }
    let cur_slots: BTreeSet<(String, String)> = manifest
        .modules
        .iter()
        .map(|m| {
            (
                m.slot.as_str().to_string(),
                format!("{:?}", m.cardinality).to_lowercase(),
            )
        })
        .collect();
    let new_slots: BTreeSet<(String, String)> = entry
        .slots
        .iter()
        .map(|s| (s.slot.clone(), s.cardinality.clone()))
        .collect();
    if !new_slots.is_empty() && new_slots != cur_slots {
        return UpdateStatus::Rejected {
            id,
            reason: "slot_changed".into(),
        };
    }
    match compatibility(entry, host_version, policy) {
        Ok(()) => UpdateStatus::UpdateAvailable {
            id,
            installed,
            latest: entry.version.clone(),
            summary: entry.summary.clone(),
            changelog_url: entry.changelog_url.clone(),
        },
        Err(reason) => UpdateStatus::UpdateIncompatible {
            id,
            installed,
            latest: entry.version.clone(),
            reason,
        },
    }
}
