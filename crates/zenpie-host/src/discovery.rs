mod cache;
mod catalog;
mod staging;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::PluginKind;
use crate::package::PackageError;

pub use cache::{
    CachedIndex, DiscoverySeen, FetchOutcome, FetchedIndex, IndexSyncCoordinator,
    UpdateSummaryCache, download_cached, fetch_index, fetch_plugin_detail, last_seen_state,
    mark_seen_state, package_cache_get, package_cache_put, read_cached_detail, read_cached_index,
    remove_source_cache,
};
pub use catalog::{
    Discovered, InstallState, UpdateStatus, check_update, check_update_with_enabled_sources,
    compatibility, current_target, discover, find_installed_plugin_dir, find_installed_plugins,
    find_replacement_entry, matching_registry_source_for_local, rebind_installed_to_registry,
    release_compatibility, resolve_installed_source_id,
};
pub use staging::{
    Staged, UpdateDiff, apply, check_min_host_version, download, has_rollback_snapshot,
    load_valid_staged, remove_staged_meta, resolve_standalone_release, rollback, save_staged_meta,
    stage_archive, stage_dir, stage_standalone_archive, validate_download_url,
};

pub const OFFICIAL_SOURCE_ID: &str = "official";
pub const OFFICIAL_SOURCE_NAME: &str = "ZenPie Official Plugins @ ZenAppDev";
pub const OFFICIAL_REPOSITORY: &str = "https://github.com/ZenAppDev/zenpie-plugins";
pub const LEGACY_OFFICIAL_INDEX_URL: &str =
    "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json";
pub const OFFICIAL_INDEX_URL: &str = "https://zenappdev.github.io/zenpie-plugins/index.json";
pub const REGISTRY_SCHEMA_VERSION: u32 = 2;
pub const MAX_INDEX_BYTES: u64 = 16 << 20;
pub const DEFAULT_FRESH_TTL_SECS: u64 = 15 * 60;
pub const SWR_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_PACKAGE_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_PACKAGE_CACHE_STALE_SECS: u64 = 14 * 86_400;
pub const STAGED_TTL_SECS: u64 = 24 * 3600;

#[derive(Debug)]
#[non_exhaustive]
pub enum DiscoveryError {
    Http(String),
    RateLimited { status: u16, reset_at: Option<u64> },
    Index(String),
    UntrustedUrl(String),
    PackageDigest { expected: String, actual: String },
    Mismatch(String),
    Package(PackageError),
    ConfirmMismatch { confirmed: String, staged: String },
    State(String),
    Io(String),
}

impl std::fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(v0) => write!(f, "网络请求失败：{v0}"),
            Self::RateLimited {
                status,
                reset_at: _,
            } => write!(f, "索引源限流（HTTP {status}），请稍后再试"),
            Self::Index(v0) => write!(f, "索引格式错误：{v0}"),
            Self::UntrustedUrl(v0) => write!(f, "下载地址不可信：{v0}"),
            Self::PackageDigest { expected, actual } => {
                write!(f, "归档 SHA-256 不一致：索引 {expected}，实际 {actual}")
            }
            Self::Mismatch(v0) => write!(f, "包内清单与索引不一致：{v0}"),
            Self::Package(v0) => std::fmt::Display::fmt(v0, f),
            Self::ConfirmMismatch { confirmed, staged } => write!(
                f,
                "确认的摘要 {confirmed} 与暂存包 {staged} 不一致，请重新查看更新"
            ),
            Self::State(v0) => write!(f, "{v0}"),
            Self::Io(v0) => write!(f, "IO 失败：{v0}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

impl From<PackageError> for DiscoveryError {
    fn from(value: PackageError) -> Self {
        Self::Package(value)
    }
}

pub fn check_plugin_id(id: &str) -> Result<(), DiscoveryError> {
    if crate::manifest::valid_id(id) {
        Ok(())
    } else {
        Err(DiscoveryError::Index(format!("无效的插件 id {id:?}")))
    }
}

pub fn normalize_repository(repo: &str) -> &str {
    let trimmed = repo.trim().trim_end_matches('/');
    trimmed
        .strip_suffix(".git")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
}

pub(super) fn repositories_match(a: &str, b: &str) -> bool {
    let a = normalize_repository(a);
    let b = normalize_repository(b);
    !a.is_empty() && a == b
}

pub(super) fn io(e: impl std::fmt::Display) -> DiscoveryError {
    DiscoveryError::Io(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub repository: String,
    pub index_url: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    pub schema_version: u32,
    #[serde(default)]
    pub sources: Vec<Source>,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            schema_version: 1,
            sources: vec![Source {
                id: OFFICIAL_SOURCE_ID.into(),
                name: OFFICIAL_SOURCE_NAME.into(),
                repository: OFFICIAL_REPOSITORY.into(),
                index_url: OFFICIAL_INDEX_URL.into(),
                enabled: true,
            }],
        }
    }
}

impl Sources {
    pub fn load(path: &Path) -> Result<Self, DiscoveryError> {
        let mut parsed = match std::fs::read_to_string(path) {
            Ok(t) => toml_edit::de::from_str::<Self>(&t)
                .map_err(|e| DiscoveryError::Index(e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(io(e)),
        };
        let mut migrated = false;
        for src in &mut parsed.sources {
            if src.id == OFFICIAL_SOURCE_ID && src.index_url.trim() == LEGACY_OFFICIAL_INDEX_URL {
                src.index_url = OFFICIAL_INDEX_URL.into();
                migrated = true;
            }
        }
        if migrated {
            let _ = parsed.save(path);
        }
        Ok(parsed)
    }

    pub fn save(&self, path: &Path) -> Result<(), DiscoveryError> {
        let text = toml_edit::ser::to_string_pretty(self).map_err(io)?;
        zenpie_x::atomic_write(path, text.as_bytes()).map_err(io)
    }

    pub fn get(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotDecl {
    pub slot: String,
    pub cardinality: String,
}

pub fn is_safe_relative_path(rel: &str) -> bool {
    let t = rel.trim();
    if t.is_empty()
        || t.starts_with('/')
        || t.contains(['\\', ':', '?', '#'])
        || t.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    let mut has_normal = false;
    for comp in Path::new(t).components() {
        match comp {
            std::path::Component::Normal(s) if !s.is_empty() => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

pub fn resolve_relative_url(index_url: &str, rel_path: &str) -> Result<String, DiscoveryError> {
    let url = index_url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(DiscoveryError::UntrustedUrl(format!(
            "索引地址不合法：{url}"
        )));
    }
    let trimmed = rel_path.trim().trim_matches('/');
    if !is_safe_relative_path(trimmed) {
        return Err(DiscoveryError::Index(format!(
            "无效的相对路径 `{rel_path}`"
        )));
    }
    let (base, _) = url
        .split(['?', '#'])
        .next()
        .and_then(|s| s.rsplit_once('/'))
        .ok_or_else(|| DiscoveryError::Index(format!("无法从索引地址推导基路径：{url}")))?;
    if base.len() <= "http://".len() {
        return Err(DiscoveryError::Index(format!("索引地址基路径无效：{url}")));
    }
    Ok(format!("{base}/{trimmed}"))
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub path: String,
    pub version: String,
    pub tag: String,
    pub abi_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_host_version: Option<String>,
    pub kind: PluginKind,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub slots: Vec<SlotDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub detail: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginReleaseVersion {
    pub version: String,
    pub tag: String,
    pub abi_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_host_version: Option<String>,
    pub kind: PluginKind,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub slots: Vec<SlotDecl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDetailIndex {
    pub schema_version: u32,
    pub id: String,
    pub repository: String,
    #[serde(default)]
    pub versions: Vec<PluginReleaseVersion>,
}

impl PluginDetailIndex {
    pub fn parse(bytes: &[u8], source: &Source, expected_id: &str) -> Result<Self, DiscoveryError> {
        let detail: Self =
            zenpie_x::json::from_slice(bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
        if detail.schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(DiscoveryError::Index(format!(
                "插件详情 schema_version {} 不受支持",
                detail.schema_version
            )));
        }
        if !repositories_match(&detail.repository, &source.repository) {
            return Err(DiscoveryError::Index(format!(
                "插件详情声明的仓库 {} 与订阅源 {} 不一致",
                detail.repository, source.repository
            )));
        }
        check_plugin_id(&detail.id)?;
        if detail.id != expected_id {
            return Err(DiscoveryError::Index(format!(
                "插件详情 id {} 与期望 {} 不一致",
                detail.id, expected_id
            )));
        }
        if detail.versions.is_empty() {
            return Err(DiscoveryError::Index(format!(
                "插件 {expected_id} 的详情缺少可用版本"
            )));
        }
        for v in &detail.versions {
            v.version.parse::<crate::Version>().map_err(|_| {
                DiscoveryError::Index(format!("插件 {expected_id} 版本号 {} 不合法", v.version))
            })?;
            if !valid_sha256_hex(&v.sha256) {
                return Err(DiscoveryError::Index(format!(
                    "插件 {expected_id} {} 缺少有效 sha256",
                    v.version
                )));
            }
        }
        Ok(detail)
    }

    pub fn best_compatible(
        &self,
        host_version: crate::Version,
        policy: &crate::HostPolicy,
    ) -> Option<&PluginReleaseVersion> {
        let mut parsed: Vec<(crate::Version, &PluginReleaseVersion)> = self
            .versions
            .iter()
            .filter_map(|v| Some((v.version.parse::<crate::Version>().ok()?, v)))
            .collect();
        parsed.sort_by(|(a, _), (b, _)| b.cmp(a));
        parsed
            .into_iter()
            .find(|(_, v)| release_compatibility(v, host_version, policy).is_ok())
            .map(|(_, v)| v)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryIndex {
    pub schema_version: u32,
    pub repository: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub plugins: Vec<RegistryEntry>,
}

impl RegistryIndex {
    pub fn parse(bytes: &[u8], source: &Source) -> Result<Self, DiscoveryError> {
        let index: Self =
            zenpie_x::json::from_slice(bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
        if index.schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(DiscoveryError::Index(format!(
                "schema_version {} 不受支持",
                index.schema_version
            )));
        }
        if !repositories_match(&index.repository, &source.repository) {
            return Err(DiscoveryError::Index(format!(
                "索引声明的仓库 {} 与订阅源 {} 不一致",
                index.repository, source.repository
            )));
        }
        let mut ids = BTreeSet::new();
        for p in &index.plugins {
            check_plugin_id(&p.id)?;
            for old_id in &p.replaces {
                check_plugin_id(old_id)?;
            }
            if !is_safe_relative_path(&p.detail) {
                return Err(DiscoveryError::Index(format!(
                    "插件 {} 的 detail 路径 `{}` 不合法",
                    p.id, p.detail
                )));
            }
            if let Some(icon) = p.icon.as_deref()
                && !is_safe_relative_path(icon)
            {
                return Err(DiscoveryError::Index(format!(
                    "插件 {} 的 icon 路径 `{icon}` 不合法",
                    p.id
                )));
            }
            if !ids.insert(p.id.as_str()) {
                return Err(DiscoveryError::Index(format!("索引中 id {} 重复", p.id)));
            }
        }
        Ok(index)
    }

    pub fn get(&self, id: &str) -> Option<&RegistryEntry> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

pub fn read_manifest(dir: &Path) -> Option<crate::Manifest> {
    crate::Manifest::parse(&std::fs::read_to_string(dir.join("plugin.toml")).ok()?).ok()
}

pub fn cleanup_staging_dirs(plugins_dir: &Path, id: &str) {
    let staging_root = plugins_dir.join(".staging");
    for entry in std::fs::read_dir(&staging_root)
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.is_dir() && read_manifest(&path).is_some_and(|m| m.id == id) {
            let _ = zenpie_x::remove_dir_all_resilient(&path);
        }
    }
}
