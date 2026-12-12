use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{HostPolicy, Manifest, PluginKind, Version, digest_dir};

use super::{
    DiscoveryError, OFFICIAL_SOURCE_ID, RegistryEntry, RegistryIndex, Source, Sources,
    check_plugin_id, io, normalize_repository, repositories_match,
};

// ------------------------------------------------------------------ 安装记录

/// 插件的安装来源（`<data>/plugin-state/<id>.json`，存放在插件目录之外，不影响联合摘要）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    /// 订阅源 id（`local_archive` / `dev_dir` 没有源）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// 来源仓库。
    pub repository: String,
    /// 安装的版本。
    pub installed_version: String,
    /// 安装的 tag。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_tag: Option<String>,
    /// 归档 SHA-256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_sha256: Option<String>,
    /// 联合 SHA-256。
    pub combined_sha256: String,
    /// 版本锁定。
    #[serde(default)]
    pub pinned: bool,
    /// `registry` / `local_archive` / `dev_dir`。
    pub origin_kind: String,
}

fn state_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("plugin-state").join(format!("{id}.json"))
}

impl InstallState {
    /// 读取。
    pub fn load(data_dir: &Path, id: &str) -> Option<Self> {
        check_plugin_id(id).ok()?;
        serde_json::from_slice(&std::fs::read(state_path(data_dir, id)).ok()?).ok()
    }

    /// 写入。
    pub fn save(&self, data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        zenpie_x::atomic_write(
            &state_path(data_dir, id),
            &serde_json::to_vec_pretty(self).map_err(io)?,
        )
        .map_err(io)
    }

    /// 删除安装记录（文件不存在时静默成功）。
    pub fn remove(data_dir: &Path, id: &str) -> Result<(), DiscoveryError> {
        check_plugin_id(id)?;
        match std::fs::remove_file(state_path(data_dir, id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io(e)),
        }
    }

    /// 写进信任账本的来源串（`<repository>@<tag>`）。
    pub fn source_label(&self) -> String {
        match &self.installed_tag {
            Some(t) => format!("{}@{t}", self.repository),
            None => self.repository.clone(),
        }
    }
}

// ------------------------------------------------------------------ 发现与比对

/// 兼容性预判。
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

/// 当前平台 target triple（与发版矩阵一致）。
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

/// 发现列表中的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovered {
    /// 源。
    pub source_id: String,
    /// 条目。
    pub entry: RegistryEntry,
    /// 本机已安装。
    pub installed: bool,
    /// 新上架（未读且未安装）。
    pub new_in_registry: bool,
    /// 不兼容原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incompatible: Option<String>,
}

/// 新插件自发现（§4.1）：只产出列表，不做任何安装。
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

/// 已安装插件的更新状态（§4.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UpdateStatus {
    /// 已是最新。
    UpToDate {
        /// id。
        id: String,
        /// 版本。
        installed: String,
    },
    /// 有可用更新。
    UpdateAvailable {
        /// id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 变更摘要。
        summary: Option<String>,
        /// 变更链接。
        changelog_url: Option<String>,
    },
    /// 新版存在但不兼容。
    UpdateIncompatible {
        /// id。
        id: String,
        /// 当前版本。
        installed: String,
        /// 最新版本。
        latest: String,
        /// 原因。
        reason: String,
    },
    /// 已锁定版本。
    Pinned {
        /// id。
        id: String,
        /// 版本。
        installed: String,
    },
    /// 本地包或开发目录，不比对远端。
    LocalOnly {
        /// id。
        id: String,
    },
    /// 来源源已被删除或停用、或索引里已没有该插件。
    SourceUnavailable {
        /// id。
        id: String,
        /// 原因。
        reason: String,
    },
    /// 新版改变了槽位声明，拒绝自动更新。
    Rejected {
        /// id。
        id: String,
        /// 原因。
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

/// Scan immediate subdirectories of `plugins_dir` and index every valid `plugin.toml` by
/// `manifest.id` (Stage 0 parse only — never executes plugin code).
///
/// When both a canonical `<plugins_dir>/<id>` directory and a non-canonical directory declare
/// the same `manifest.id`, the canonical directory takes precedence.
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

/// Resolve an installed plugin's actual directory and parsed manifest by `manifest.id`,
/// preferring `<plugins_dir>/<id>` and falling back to scanning subdirectories.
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

/// Check whether an installed `LocalOnly` plugin (`dev_dir`, `local_archive`, or missing state)
/// declares a normalized `repository` matching an enabled subscribed source whose cached index
/// ships `manifest.id`, allowing an explicit user-triggered switch back to registry updates
/// without violating ADR-0013 source binding.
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

/// Explicitly rebind a locally installed plugin (`dev_dir` / `local_archive` / legacy) to an
/// enabled subscribed registry source whose normalized `repository` matches `manifest.repository`
/// (ADR-0013 strict source binding; never switches across repositories).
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

/// Look up a replacement plugin entry in cached subscribed indexes when an installed plugin ID
/// was renamed or superseded via `replaces`.
pub fn find_replacement_entry<'a>(
    old_id: &str,
    indexes: &'a BTreeMap<String, RegistryIndex>,
) -> Option<(&'a str, &'a RegistryEntry)> {
    // Prefer the official source when multiple sources declare a replacement.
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

/// Resolve the bound registry `source_id` for an already-installed plugin (ADR-0013 source binding).
///
/// - When [`InstallState`] is present:
///   - `origin_kind == "registry"` with a recorded `source_id` is allowed; if that source still
///     exists in `sources`, its normalized `repository` must match `state.repository`.
///   - `origin_kind == "repo_release"` is allowed **only** when `state.repository` and
///     `manifest.repository` match and resolve to an enabled subscribed source with the exact
///     same normalized `repository` (zero cross-repo switching).
///   - Explicit local installs (`dev_dir`, `local_archive`) are rejected unless the user
///     explicitly rebinds via [`rebind_installed_to_registry`].
/// - When [`InstallState`] is absent (install without `plugin-state/<id>.json`): fall back
///   strictly to an enabled subscribed source whose normalized `repository` equals
///   `manifest.repository`. Empty or non-matching repositories are rejected to block cross-repo
///   spoofing.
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

/// 比对一个已安装插件。**只认它最初安装的来源仓库**：其他源出现同名 id 绝不会被当作更新（ADR-0013 防跨源劫持）。
///
/// - `origin_kind == "registry"`：严格比对原 `source_id` 且验证仓库一致；
/// - `origin_kind == "repo_release"`：仅当 `state.repository`、`manifest.repository` 与某个已启用订阅源的
///   规范化仓库地址完全一致且该索引包含该插件 `id` 时，才从该同源索引检查更新，否则保持 [`UpdateStatus::LocalOnly`]；
/// - `state == None`（缺少 `plugin-state/<id>.json`）：仅当 `manifest.repository` 与某个已启用订阅源
///   完全一致且包含该插件 `id` 时回落同源比对；
/// - `dev_dir` / `local_archive` 默认保持 [`UpdateStatus::LocalOnly`]，绝不静默覆盖开发构建。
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

/// 比对一个已安装插件，并在缺少本地索引缓存时依据 `enabled_sources` 区分「尚未同步冷缓存」与「源已停用/删除」。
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
