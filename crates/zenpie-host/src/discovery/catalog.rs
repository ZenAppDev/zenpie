use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{HostPolicy, Manifest, PluginKind, Version, digest_dir};

use super::{
    DiscoveryError, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, RegistryEntry, RegistryIndex, Source,
    Sources, check_plugin_id, io, normalize_repository, repositories_match,
};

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

const AUTO_UPDATE_STATE_SCHEMA_VERSION: u32 = 1;
const LOCAL_PLUGINS_REV_FILE: &str = ".local-rev";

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
        return;
    }
    if let Ok(bytes) = zenpie_x::json::to_vec_pretty(doc) {
        let _ = zenpie_x::atomic_write(&path, &bytes);
    }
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
        match std::fs::remove_file(state_path(data_dir, id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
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
        if trimmed.eq_ignore_ascii_case(OFFICIAL_SOURCE_ID) {
            return true;
        }
        let repo = trimmed.split('@').next().unwrap_or(trimmed);
        repositories_match(repo, OFFICIAL_REPOSITORY)
    }

    pub fn is_official_installed(data_dir: &Path, id: &str, fallback_source: &str) -> bool {
        match Self::load(data_dir, id) {
            Some(st) => st.is_official_registry(),
            None => Self::is_official_source_label(fallback_source),
        }
    }

    pub fn read_local_rev(plugins_dir: &Path) -> u64 {
        std::fs::read_to_string(plugins_dir.join(LOCAL_PLUGINS_REV_FILE))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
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
        let doc = load_auto_update_state(data_dir);
        let Some(entry) = doc.entries.get(id) else {
            return false;
        };
        if entry.version != latest_version {
            return false;
        }
        match entry.kind {
            AutoUpdateEntryKind::ManualReview => true,
            AutoUpdateEntryKind::Failed {
                retry_after_unix, ..
            } => now < retry_after_unix,
        }
    }

    pub fn record_auto_update_manual_review(data_dir: &Path, id: &str, version: &str) {
        if check_plugin_id(id).is_err() || version.trim().is_empty() {
            return;
        }
        let mut doc = load_auto_update_state(data_dir);
        doc.entries.insert(
            id.to_string(),
            AutoUpdateEntry {
                version: version.to_string(),
                kind: AutoUpdateEntryKind::ManualReview,
            },
        );
        save_auto_update_state(data_dir, &doc);
    }

    pub fn record_auto_update_failure(data_dir: &Path, id: &str, version: &str, now: u64) {
        if check_plugin_id(id).is_err() || version.trim().is_empty() {
            return;
        }
        let mut doc = load_auto_update_state(data_dir);
        let attempts = match doc.entries.get(id) {
            Some(AutoUpdateEntry {
                version: prev_ver,
                kind: AutoUpdateEntryKind::Failed { attempts, .. },
            }) if prev_ver == version => attempts.saturating_add(1),
            _ => 1,
        };
        let retry_after_unix = now.saturating_add(failure_backoff_secs(attempts));
        doc.entries.insert(
            id.to_string(),
            AutoUpdateEntry {
                version: version.to_string(),
                kind: AutoUpdateEntryKind::Failed {
                    attempts,
                    retry_after_unix,
                },
            },
        );
        save_auto_update_state(data_dir, &doc);
    }

    pub fn clear_auto_update_suppression(data_dir: &Path, id: &str) {
        let mut doc = load_auto_update_state(data_dir);
        if doc.entries.remove(id).is_some() {
            save_auto_update_state(data_dir, &doc);
        }
    }
}

pub fn compatibility(
    entry: &RegistryEntry,
    host_version: Version,
    policy: &HostPolicy,
) -> Result<(), String> {
    if !crate::version_supported(&entry.abi_version, crate::SUPPORTED_ABI_VERSIONS) {
        return Err(format!(
            "需要 ABI {}，宿主支持 {}",
            entry.abi_version,
            crate::SUPPORTED_ABI_VERSIONS.join(" / ")
        ));
    }
    if let Some(min) = &entry.min_host_version {
        let need: Version = min
            .parse()
            .map_err(|_| format!("min_host_version {min} 不合法"))?;
        if need > host_version {
            return Err(format!("需要 ZenPie >= {min}"));
        }
    }
    if entry.kind == PluginKind::RustDylib {
        if !policy.allow_dylib_plugins {
            return Err("当前宿主策略不允许原生动态库插件".into());
        }
        let triple = current_target();
        if !entry.targets.iter().any(|t| t == triple || t == "*") {
            return Err(format!("未发布 {triple} 的原生库"));
        }
    }
    Ok(())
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
    if let Some(official) = indexes.get(OFFICIAL_SOURCE_ID)
        && repositories_match(&official.repository, repository)
        && official.get(id).is_some()
    {
        return Some(official);
    }
    indexes
        .values()
        .find(|idx| repositories_match(&idx.repository, repository) && idx.get(id).is_some())
}

fn find_matching_source<'a>(repository: &str, sources: &'a Sources) -> Option<&'a Source> {
    if let Some(official) = sources.get(OFFICIAL_SOURCE_ID)
        && official.enabled
        && repositories_match(&official.repository, repository)
    {
        return Some(official);
    }
    sources
        .sources
        .iter()
        .find(|s| s.enabled && repositories_match(&s.repository, repository))
}

pub fn find_installed_plugins(plugins_dir: &Path) -> BTreeMap<String, (PathBuf, Manifest)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(plugins_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    dirs.sort();
    let mut out: BTreeMap<String, (PathBuf, Manifest)> = BTreeMap::new();
    for dir in dirs {
        let toml_path = dir.join("plugin.toml");
        if !toml_path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&toml_path) else {
            continue;
        };
        let Ok(manifest) = Manifest::parse(&text) else {
            continue;
        };
        if check_plugin_id(&manifest.id).is_err() {
            continue;
        }
        let is_canonical = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == manifest.id);
        match out.get(&manifest.id) {
            Some((existing, _))
                if existing
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == manifest.id) => {}
            Some(_) if !is_canonical => {}
            _ => {
                out.insert(manifest.id.clone(), (dir, manifest));
            }
        }
    }
    out
}

pub fn find_installed_plugin_dir(plugins_dir: &Path, id: &str) -> Option<(PathBuf, Manifest)> {
    check_plugin_id(id).ok()?;
    let canonical = plugins_dir.join(id);
    if canonical.join("plugin.toml").is_file()
        && let Ok(text) = std::fs::read_to_string(canonical.join("plugin.toml"))
        && let Ok(manifest) = Manifest::parse(&text)
        && manifest.id == id
    {
        return Some((canonical, manifest));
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
    if !repositories_match(&index.repository, &src.repository) {
        return None;
    }
    index.get(&manifest.id)?;
    Some(src)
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
    let combined_sha256 = digest_dir(&dir, &manifest)
        .ok()
        .or_else(|| prev.as_ref().map(|p| p.combined_sha256.clone()))
        .unwrap_or_default();
    let next = InstallState {
        source_id: Some(src.id.clone()),
        repository: src.repository.clone(),
        installed_version: manifest.version.clone(),
        installed_tag: None,
        package_sha256: None,
        combined_sha256,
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
    if let Some(official) = indexes.get(OFFICIAL_SOURCE_ID)
        && let Some(entry) = official
            .plugins
            .iter()
            .find(|p| p.replaces.iter().any(|r| r == old_id))
    {
        return Some((OFFICIAL_SOURCE_ID, entry));
    }
    for (sid, idx) in indexes {
        if let Some(entry) = idx
            .plugins
            .iter()
            .find(|p| p.replaces.iter().any(|r| r == old_id))
        {
            return Some((sid.as_str(), entry));
        }
    }
    None
}

pub fn resolve_installed_source_id(
    manifest: &Manifest,
    state: Option<&InstallState>,
    sources: &Sources,
) -> Result<String, DiscoveryError> {
    match state {
        Some(st) => {
            if st.origin_kind == "repo_release" {
                if !repositories_match(&st.repository, &manifest.repository) {
                    return Err(DiscoveryError::Mismatch(format!(
                        "插件 {} 的安装仓库 {} 与清单仓库 {} 不一致",
                        manifest.id, st.repository, manifest.repository
                    )));
                }
                let src = find_matching_source(&st.repository, sources).ok_or_else(|| {
                    DiscoveryError::State(format!(
                        "插件 {} 来自独立仓库，未匹配已启用的同源订阅源，不能从索引更新",
                        manifest.id
                    ))
                })?;
                return Ok(src.id.clone());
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
        None => {
            let src = find_matching_source(&manifest.repository, sources).ok_or_else(|| {
                DiscoveryError::State(format!(
                    "插件 {} 没有安装来源记录，且其声明仓库未匹配任何已启用的订阅源，不能从索引更新",
                    manifest.id
                ))
            })?;
            Ok(src.id.clone())
        }
    }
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

pub fn check_update_with_enabled_sources(
    manifest: &Manifest,
    state: Option<&InstallState>,
    indexes: &BTreeMap<String, RegistryIndex>,
    enabled_sources: &BTreeSet<String>,
    host_version: Version,
    policy: &HostPolicy,
) -> UpdateStatus {
    let id = manifest.id.clone();
    let entry = match state {
        Some(st) => {
            if st.origin_kind == "repo_release" {
                if st.pinned {
                    return UpdateStatus::Pinned {
                        id,
                        installed: manifest.version.clone(),
                    };
                }
                if !repositories_match(&st.repository, &manifest.repository) {
                    return UpdateStatus::LocalOnly { id };
                }
                let Some(index) = find_matching_index(&id, &st.repository, indexes) else {
                    return UpdateStatus::LocalOnly { id };
                };
                let Some(entry) = index.get(&id) else {
                    return UpdateStatus::LocalOnly { id };
                };
                entry
            } else {
                if st.origin_kind != "registry" {
                    return UpdateStatus::LocalOnly { id };
                }
                if st.pinned {
                    return UpdateStatus::Pinned {
                        id,
                        installed: manifest.version.clone(),
                    };
                }
                let Some(source_id) = st.source_id.as_deref() else {
                    return UpdateStatus::SourceUnavailable {
                        id,
                        reason: "来源订阅源不可用".into(),
                    };
                };
                let Some(index) = indexes.get(source_id) else {
                    if enabled_sources.contains(source_id) {
                        return UpdateStatus::UpToDate {
                            id,
                            installed: manifest.version.clone(),
                        };
                    }
                    return UpdateStatus::SourceUnavailable {
                        id,
                        reason: "来源订阅源不可用".into(),
                    };
                };
                if !normalize_repository(&st.repository).is_empty()
                    && !repositories_match(&index.repository, &st.repository)
                {
                    return UpdateStatus::SourceUnavailable {
                        id,
                        reason: "来源订阅源仓库与安装记录不一致".into(),
                    };
                }
                let Some(entry) = index.get(&id) else {
                    return UpdateStatus::SourceUnavailable {
                        id,
                        reason: "来源索引中已没有该插件".into(),
                    };
                };
                entry
            }
        }
        None => {
            let Some(index) = find_matching_index(&id, &manifest.repository, indexes) else {
                return UpdateStatus::LocalOnly { id };
            };
            let Some(entry) = index.get(&id) else {
                return UpdateStatus::LocalOnly { id };
            };
            entry
        }
    };
    let installed = manifest.version.clone();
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
    let current_slots: Vec<(String, String)> = manifest
        .modules
        .iter()
        .map(|m| {
            (
                m.slot.as_str().to_string(),
                format!("{:?}", m.cardinality).to_lowercase(),
            )
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let new_slots: Vec<(String, String)> = entry
        .slots
        .iter()
        .map(|s| (s.slot.clone(), s.cardinality.clone()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !new_slots.is_empty() && new_slots != current_slots {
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
