//! 插件索引自发现、更新检查与安全更新（ADR-0013）。
//!
//! ```text
//! sources.toml ──fetch_index (ETag / 304 / 离线回落缓存)──▶ RegistryIndex
//!      │                                                         │
//!      │                     ┌───────────── discover()：NewInRegistry（只展示，绝不自动安装）
//!      │                     └───────────── check_updates()：按「最初安装来源」比对，防跨源劫持
//!      ▼
//! stage()：URL 白名单 → 流式下载（≤ 64 MiB）→ 包 SHA-256 == 索引 → 安全解包 → 核对 id/version/repository
//!          → Stage 0 解析新清单 + 联合 SHA-256 → UpdateDiff（权限扩张 / 升格 rust-dylib 需逐个确认）
//! apply()：旧版运行文件（保留 data/）移入 .rollback/<id>/<旧版本>/ → 新版就位 → 写安装记录
//! rollback()：还原最近一份快照（data/ 原样保留）
//! ```
//!
//! 双宿主共用：`zenpie-gateway`（网关槽位）与 `zenpie-agent`（`skills` / `agent`）都调用这里。

mod cache;
mod catalog;
mod staging;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::PluginKind;
use crate::package::PackageError;

pub use cache::{
    CachedIndex, DiscoverySeen, FetchOutcome, FetchedIndex, IndexSyncCoordinator,
    UpdateSummaryCache, download_cached, fetch_index, last_seen_state, mark_seen_state,
    package_cache_get, package_cache_put, read_cached_index, remove_source_cache,
};
pub use catalog::{
    Discovered, InstallState, UpdateStatus, check_update, check_update_with_enabled_sources,
    compatibility, current_target, discover, find_installed_plugin_dir, find_installed_plugins,
    find_replacement_entry, matching_registry_source_for_local, rebind_installed_to_registry,
    resolve_installed_source_id,
};
pub use staging::{
    Staged, UpdateDiff, apply, check_min_host_version, download, has_rollback_snapshot,
    load_valid_staged, remove_staged_meta, resolve_standalone_release, rollback, save_staged_meta,
    stage_archive, stage_dir, stage_standalone_archive, validate_download_url,
};

/// 官方索引源 id。
pub const OFFICIAL_SOURCE_ID: &str = "official";
/// 官方索引源展示名称。
pub const OFFICIAL_SOURCE_NAME: &str = "ZenPie Official Plugins @ ZenAppDev";
/// 官方插件仓。
pub const OFFICIAL_REPOSITORY: &str = "https://github.com/ZenAppDev/zenpie-plugins";
/// 官方索引地址。
pub const OFFICIAL_INDEX_URL: &str =
    "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/registry.json";
/// 索引缓存默认 Fresh TTL：30 分钟（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
pub const DEFAULT_FRESH_TTL_SECS: u64 = 30 * 60;
/// SWR 后台索引同步请求总超时：10 秒（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
pub const SWR_SYNC_TIMEOUT: Duration = Duration::from_secs(10);
/// 内容寻址插件归档缓存容量上限：256 MiB（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
pub const DEFAULT_PACKAGE_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// 内容寻址归档优先淘汰未访问窗口：14 天（09-persistence-and-caching.md 的「缓存怎么刷新」一节）。
pub const DEFAULT_PACKAGE_CACHE_STALE_SECS: u64 = 14 * 86_400;
/// 待用户确认的暂存包元数据默认保留 TTL：24 小时（09-persistence-and-caching.md 的「目录分工」一节）。
pub const STAGED_TTL_SECS: u64 = 24 * 3600;

/// 自发现与更新失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DiscoveryError {
    /// 网络。
    #[error("网络请求失败：{0}")]
    Http(String),
    /// 限流（403 / 429），附可重试时间（Unix 秒）。
    #[error("索引源限流（HTTP {status}），请稍后再试")]
    RateLimited {
        /// 状态码。
        status: u16,
        /// `X-RateLimit-Reset`。
        reset_at: Option<u64>,
    },
    /// 索引格式。
    #[error("索引格式错误：{0}")]
    Index(String),
    /// 下载地址不在来源仓库的 Release 下。
    #[error("下载地址不可信：{0}")]
    UntrustedUrl(String),
    /// 归档 SHA-256 与索引不一致。
    #[error("归档 SHA-256 不一致：索引 {expected}，实际 {actual}")]
    PackageDigest {
        /// 索引声明。
        expected: String,
        /// 实际。
        actual: String,
    },
    /// 包内清单与索引不一致。
    #[error("包内清单与索引不一致：{0}")]
    Mismatch(String),
    /// 解包。
    #[error(transparent)]
    Package(#[from] PackageError),
    /// 用户确认的摘要与暂存的不一致（TOCTOU）。
    #[error("确认的摘要 {confirmed} 与暂存包 {staged} 不一致，请重新查看更新")]
    ConfirmMismatch {
        /// 用户确认的。
        confirmed: String,
        /// 暂存的。
        staged: String,
    },
    /// 状态冲突（没有可回退的快照、插件不存在等）。
    #[error("{0}")]
    State(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

/// 检查来自管理请求或索引的插件标识，供构造本地路径前调用。
pub fn check_plugin_id(id: &str) -> Result<(), DiscoveryError> {
    if crate::manifest::valid_id(id) {
        Ok(())
    } else {
        Err(DiscoveryError::Index(format!("无效的插件 id {id:?}")))
    }
}

/// Normalize a repository URL for strict equality comparison: trim whitespace,
/// trailing `/`, and an optional `.git` suffix without relaxing scheme, host, or path.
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

// ------------------------------------------------------------------ 订阅源

/// 一个索引订阅源（`<data>/plugin-sources.toml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// id。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub name: String,
    /// 来源仓库（下载地址必须落在其 Release 下）。
    pub repository: String,
    /// `registry.json` 地址。
    pub index_url: String,
    /// 是否启用。
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// 订阅源清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    /// 格式版本。
    pub schema_version: u32,
    /// 源列表。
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
    /// 读取；文件不存在时返回仅含官方源的默认清单。
    pub fn load(path: &Path) -> Result<Self, DiscoveryError> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml_edit::de::from_str(&t).map_err(|e| DiscoveryError::Index(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(io(e)),
        }
    }

    /// 原子写回。
    pub fn save(&self, path: &Path) -> Result<(), DiscoveryError> {
        let text = toml_edit::ser::to_string_pretty(self).map_err(io)?;
        zenpie_x::atomic_write(path, text.as_bytes()).map_err(io)
    }

    /// 按 id 查找。
    pub fn get(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }
}

// ------------------------------------------------------------------ 索引

/// 索引条目的槽位声明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotDecl {
    /// 槽位。
    pub slot: String,
    /// 基数。
    pub cardinality: String,
}

/// `registry.json` 的一个条目（ADR-0013）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    /// id。
    pub id: String,
    /// 名称。
    pub name: String,
    /// 简介。
    #[serde(default)]
    pub description: String,
    /// 许可证。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 仓库内路径。
    pub path: String,
    /// 版本。
    pub version: String,
    /// Release tag。
    pub tag: String,
    /// ABI 版本。
    pub abi_version: String,
    /// 声明式 UI 版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_version: Option<String>,
    /// 最低宿主版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_host_version: Option<String>,
    /// 形态。
    pub kind: PluginKind,
    /// 原生库目标。
    #[serde(default)]
    pub targets: Vec<String>,
    /// 槽位。
    #[serde(default)]
    pub slots: Vec<SlotDecl>,
    /// 下载地址。
    pub download_url: String,
    /// 归档 SHA-256。
    pub sha256: String,
    /// 发布时间。
    #[serde(default)]
    pub published_at: String,
    /// 一句话变更。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 变更链接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changelog_url: Option<String>,
    /// 弃用提示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<serde_json::Value>,
    /// 该插件取代的旧插件 id 列表（例如更名或合并插件声明 `replaces = ["old-id"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
}

/// `registry.json`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryIndex {
    /// 格式版本。
    pub schema_version: u32,
    /// 仓库。
    pub repository: String,
    /// 修订号。
    #[serde(default)]
    pub revision: u64,
    /// 更新时间。
    #[serde(default)]
    pub updated_at: String,
    /// 插件。
    #[serde(default)]
    pub plugins: Vec<RegistryEntry>,
}

impl RegistryIndex {
    /// 解析并做基本校验：schema、仓库与订阅源一致、id 唯一。
    pub fn parse(bytes: &[u8], source: &Source) -> Result<Self, DiscoveryError> {
        let index: Self =
            serde_json::from_slice(bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
        if index.schema_version != 1 {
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
            if !ids.insert(p.id.as_str()) {
                return Err(DiscoveryError::Index(format!("索引中 id {} 重复", p.id)));
            }
        }
        Ok(index)
    }

    /// 按 id 查找。
    pub fn get(&self, id: &str) -> Option<&RegistryEntry> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

/// 从插件目录读取并解析 `plugin.toml` 清单（缺失或格式非法返回 `None`）。
pub fn read_manifest(dir: &Path) -> Option<crate::Manifest> {
    crate::Manifest::parse(&std::fs::read_to_string(dir.join("plugin.toml")).ok()?).ok()
}

/// 清理 `<plugins_dir>/.staging/` 中属于指定插件 `id` 的遗留暂存目录（安全递归清只读 + 退避重试）。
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
