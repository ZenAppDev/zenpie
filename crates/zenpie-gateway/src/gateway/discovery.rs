//! 网关侧的插件自发现、安装、更新、回滚与版本锁定（ADR-0013）。
//!
//! 核心逻辑在 `zenpie_host::discovery`（双宿主共用）；这里只做编排：订阅源持久化、暂存预览、
//! 信任账本与热重载联动、失败自动回滚，以及管理 API / IPC 的入口。
//!
//! 网关只管理网关槽位插件；`skills` / `agent` 插件由桌面端内嵌的 `zenpie-agent` 管理（D5）。

mod stage;
#[cfg(test)]
mod tests;

pub(crate) use self::stage::admin_routes;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use zenpie_api::{
    CacheMode, DiscoveredPlugin, PluginCatalogResponse, PluginSyncRequest, PluginSyncResponse,
    RegistryEntryInfo, RegistrySlot, SourceSyncInfo,
};
use zenpie_host::Manifest;
use zenpie_host::discovery::{
    self, DEFAULT_FRESH_TTL_SECS, Discovered, FetchOutcome, InstallState, RegistryIndex, Source,
    Sources, UpdateStatus, UpdateSummaryCache,
};
use zenpie_x::dirs::Dirs;

use super::state::host_version;
use super::{GatewayError, Shared};

/// 已安装插件绑定的来源（写进信任账本的 `source`）；没有安装记录时返回 `None`。
pub fn installed_source(dirs: &Dirs, id: &str) -> Option<String> {
    InstallState::load(&dirs.data, id).map(|s| s.source_label())
}

fn de(e: impl std::fmt::Display) -> GatewayError {
    GatewayError::Invalid(e.to_string())
}

fn sources_read_path(s: &Shared) -> std::path::PathBuf {
    s.dirs.plugin_sources_path()
}

fn sources_write_path(s: &Shared) -> std::path::PathBuf {
    s.dirs.plugin_sources_path()
}

fn fresh_ttl_secs() -> u64 {
    std::env::var("ZENPIE_INDEX_FRESH_TTL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_FRESH_TTL_SECS)
}

fn to_api_discovered(d: Discovered) -> DiscoveredPlugin {
    DiscoveredPlugin {
        source_id: d.source_id,
        entry: RegistryEntryInfo {
            id: d.entry.id,
            name: d.entry.name,
            description: d.entry.description,
            license: d.entry.license,
            path: d.entry.path,
            version: d.entry.version,
            tag: d.entry.tag,
            abi_version: d.entry.abi_version,
            decl_version: d.entry.decl_version,
            min_host_version: d.entry.min_host_version,
            kind: d.entry.kind.as_str().to_string(),
            targets: d.entry.targets,
            slots: d
                .entry
                .slots
                .into_iter()
                .map(|s| RegistrySlot {
                    slot: s.slot,
                    cardinality: s.cardinality,
                })
                .collect(),
            download_url: d.entry.download_url,
            sha256: d.entry.sha256,
            published_at: d.entry.published_at,
            summary: d.entry.summary,
            changelog_url: d.entry.changelog_url,
            deprecated: d.entry.deprecated,
        },
        installed: d.installed,
        new_in_registry: d.new_in_registry,
        incompatible: d.incompatible,
    }
}

fn outcome_label(o: FetchOutcome) -> &'static str {
    match o {
        FetchOutcome::Fetched => "fetched",
        FetchOutcome::NotModified => "not_modified",
        FetchOutcome::Cached => "cached",
        FetchOutcome::Offline => "offline",
        _ => "fetched",
    }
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
    #[cfg(windows)]
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows Permissions lacks Unix mode bits; Unix uses PermissionsExt below"
            )]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        let mode = perms.mode();
        let writable = if meta.is_dir() {
            mode | 0o700
        } else {
            mode | 0o600
        };
        if writable != mode {
            perms.set_mode(writable);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

/// 跨平台清理目录：删除前清除只读属性，Windows 上遇到短暂文件占用（错误 5/32/145）按指数退避重试。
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

impl Shared {
    /// 订阅源清单（优先读 `config/plugin-sources.toml`，兼容旧 `data/plugin-sources.toml`）。
    pub fn sources(&self) -> Result<Sources, GatewayError> {
        Sources::load(&sources_read_path(self)).map_err(de)
    }

    /// 添加订阅源。`repository` 必须是 https（开发模式除外）；`index_url` 缺省按 GitHub 约定推导。
    pub fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<Source, GatewayError> {
        let repository = repository.trim_end_matches('/').to_string();
        let https = repository.starts_with("https://");
        if !(https || (self.dev_network && repository.starts_with("http://"))) {
            return Err(GatewayError::Invalid(format!(
                "插件来源仓库 {repository} 必须是 https 地址"
            )));
        }
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(GatewayError::Invalid(format!("插件来源 id `{id}` 不合法")));
        }
        let index_url = match index_url {
            Some(u) => u.to_string(),
            None => match repository.strip_prefix("https://github.com/") {
                Some(path) => {
                    format!("https://raw.githubusercontent.com/{path}/main/registry.json")
                }
                None => format!("{repository}/raw/main/registry.json"),
            },
        };
        let mut all = self.sources()?;
        if all.get(id).is_some() {
            return Err(GatewayError::Invalid(format!("插件来源 {id} 已存在")));
        }
        let src = Source {
            id: id.to_string(),
            name: id.to_string(),
            repository,
            index_url,
            enabled: true,
        };
        all.sources.push(src.clone());
        all.save(&sources_write_path(self)).map_err(de)?;
        self.emit("plugin.sources_changed", json!({"added": id}));
        Ok(src)
    }

    /// 删除订阅源（已安装插件不受影响，同时删除对应索引缓存，§4.2）。
    pub fn remove_source(&self, id: &str) -> Result<(), GatewayError> {
        let mut all = self.sources()?;
        let before = all.sources.len();
        all.sources.retain(|s| s.id != id);
        if all.sources.len() == before {
            return Err(GatewayError::NotFound(format!("插件来源 {id}")));
        }
        all.save(&sources_write_path(self)).map_err(de)?;
        discovery::remove_source_cache(&self.dirs.cache, id);
        self.emit("plugin.sources_changed", json!({"removed": id}));
        Ok(())
    }

    /// 按缓存模式获取启用源的索引：
    /// - `CacheMode::CacheOnly`：严格零外网请求，只读本地 `cache/discovery/<src>.json`；
    /// - `CacheMode::Swr`：Fresh TTL（30 分钟）内零网络，过期走 Single-Flight + ETag；
    /// - `CacheMode::ForceRefresh`：绕过 Fresh TTL，仍走 Single-Flight + ETag。
    async fn indexes_with_mode(
        &self,
        only: Option<&str>,
        mode: CacheMode,
    ) -> Result<(BTreeMap<String, RegistryIndex>, Vec<SourceSyncInfo>), GatewayError> {
        let now = zenpie_x::now_unix_secs();
        let ttl = fresh_ttl_secs();
        let mut out = BTreeMap::new();
        let mut infos = Vec::new();
        for src in self.sources()?.sources.into_iter().filter(|s| s.enabled) {
            if only.is_some_and(|o| o != src.id) {
                continue;
            }
            if mode == CacheMode::CacheOnly {
                match discovery::read_cached_index(&src, &self.dirs.cache, now, ttl) {
                    Some(c) => {
                        infos.push(SourceSyncInfo {
                            source: src.id.clone(),
                            outcome: "cached".into(),
                            fetched_at: Some(c.fetched_at),
                            revision: Some(c.index.revision),
                            stale: c.stale,
                            rate_limit_until: c.rate_limit_until,
                            error: None,
                        });
                        out.insert(src.id.clone(), c.index);
                    }
                    None => {
                        infos.push(SourceSyncInfo {
                            source: src.id.clone(),
                            outcome: "empty".into(),
                            fetched_at: None,
                            revision: None,
                            stale: true,
                            rate_limit_until: None,
                            error: None,
                        });
                    }
                }
                continue;
            }
            let force = mode == CacheMode::ForceRefresh;
            let http = self.http_client();
            match self
                .sync_coord
                .sync_source(&http, &src, &self.dirs.cache, now, ttl, force)
                .await
            {
                Ok(f) => {
                    let stale = matches!(f.outcome, FetchOutcome::Offline)
                        && now.saturating_sub(f.fetched_at) >= ttl;
                    infos.push(SourceSyncInfo {
                        source: src.id.clone(),
                        outcome: outcome_label(f.outcome).into(),
                        fetched_at: Some(f.fetched_at),
                        revision: Some(f.index.revision),
                        stale,
                        rate_limit_until: f.rate_limit_until,
                        error: None,
                    });
                    out.insert(src.id.clone(), f.index);
                }
                Err(e) => {
                    infos.push(SourceSyncInfo {
                        source: src.id.clone(),
                        outcome: "error".into(),
                        fetched_at: None,
                        revision: None,
                        stale: true,
                        rate_limit_until: None,
                        error: Some(e.to_string()),
                    });
                }
            }
        }
        Ok((out, infos))
    }

    fn installed_ids(&self) -> BTreeSet<String> {
        discovery::find_installed_plugins(&self.dirs.plugins())
            .into_keys()
            .collect()
    }

    /// 纯本地只读索引目录（`GET /api/v1/plugins/catalog`，严禁发起任何外网请求，11 规范 §4.3）。
    pub fn catalog_local(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<PluginCatalogResponse, GatewayError> {
        let now = zenpie_x::now_unix_secs();
        let ttl = fresh_ttl_secs();
        let installed = self.installed_ids();
        let mut list: Vec<DiscoveredPlugin> = Vec::new();
        let mut sources = Vec::new();
        let mut last_synced_at: Option<u64> = None;
        let mut any_stale = false;

        for src in self.sources()?.sources.into_iter().filter(|s| s.enabled) {
            if source.is_some_and(|o| o != src.id) {
                continue;
            }
            match discovery::read_cached_index(&src, &self.dirs.cache, now, ttl) {
                Some(cached) => {
                    if cached.stale {
                        any_stale = true;
                    }
                    last_synced_at = Some(
                        last_synced_at
                            .map_or(cached.fetched_at, |prev| prev.max(cached.fetched_at)),
                    );
                    let seen = discovery::last_seen_state(&self.dirs.state, &src.id);
                    let items = discovery::discover(
                        &src.id,
                        &cached.index,
                        &installed,
                        &seen,
                        host_version(),
                        &self.host_policy,
                    );
                    if mark_seen {
                        let ids: Vec<String> =
                            cached.index.plugins.iter().map(|p| p.id.clone()).collect();
                        discovery::mark_seen_state(&self.dirs.state, &src.id, &ids).map_err(de)?;
                    }
                    list.extend(items.into_iter().map(to_api_discovered));
                    sources.push(SourceSyncInfo {
                        source: src.id.clone(),
                        outcome: "cached".into(),
                        fetched_at: Some(cached.fetched_at),
                        revision: Some(cached.index.revision),
                        stale: cached.stale,
                        rate_limit_until: cached.rate_limit_until,
                        error: None,
                    });
                }
                None => {
                    any_stale = true;
                    sources.push(SourceSyncInfo {
                        source: src.id.clone(),
                        outcome: "empty".into(),
                        fetched_at: None,
                        revision: None,
                        stale: true,
                        rate_limit_until: None,
                        error: None,
                    });
                }
            }
        }
        let new = list.iter().filter(|d| d.new_in_registry).count();
        Ok(PluginCatalogResponse {
            plugins: list,
            new,
            last_synced_at,
            stale: any_stale,
            sources,
        })
    }

    /// 纯本地更新比对（`GET /api/v1/plugins/updates`，仅基于本地缓存索引，严禁发外网请求，11 规范 §4.3）。
    pub fn updates_local(&self) -> Result<Vec<UpdateStatus>, GatewayError> {
        let now = zenpie_x::now_unix_secs();
        let ttl = fresh_ttl_secs();
        let mut indexes = BTreeMap::new();
        let mut enabled_sources = BTreeSet::new();
        for src in self.sources()?.sources.into_iter().filter(|s| s.enabled) {
            enabled_sources.insert(src.id.clone());
            if let Some(c) = discovery::read_cached_index(&src, &self.dirs.cache, now, ttl) {
                indexes.insert(src.id.clone(), c.index);
            }
        }
        self.compute_updates_from_indexes(&indexes, &enabled_sources)
    }

    fn compute_updates_from_indexes(
        &self,
        indexes: &BTreeMap<String, RegistryIndex>,
        enabled_sources: &BTreeSet<String>,
    ) -> Result<Vec<UpdateStatus>, GatewayError> {
        let mut installed = Vec::new();
        for (_id, (_dir, m)) in discovery::find_installed_plugins(&self.dirs.plugins()) {
            let state = InstallState::load(&self.dirs.data, &m.id);
            installed.push((m, state));
        }
        let inputs: Vec<(&Manifest, Option<&InstallState>)> =
            installed.iter().map(|(m, st)| (m, st.as_ref())).collect();
        let host_ver = host_version();
        let all_enabled_cached = enabled_sources.iter().all(|sid| indexes.contains_key(sid));
        let fp =
            UpdateSummaryCache::fingerprint_inputs(&inputs, indexes, host_ver, &self.host_policy);
        if all_enabled_cached
            && let Some(cached) = UpdateSummaryCache::load_matching(&self.dirs.cache, &fp)
            && !cached
                .updates
                .iter()
                .any(|u| matches!(u, UpdateStatus::SourceUnavailable { .. }))
        {
            return Ok(cached.updates);
        }
        let mut out = Vec::new();
        for (m, state) in &installed {
            out.push(discovery::check_update_with_enabled_sources(
                m,
                state.as_ref(),
                indexes,
                enabled_sources,
                host_ver,
                &self.host_policy,
            ));
        }
        let has_source_unavailable = out
            .iter()
            .any(|u| matches!(u, UpdateStatus::SourceUnavailable { .. }));
        if all_enabled_cached && !has_source_unavailable {
            let summary = UpdateSummaryCache {
                schema_version: UpdateSummaryCache::SCHEMA_VERSION,
                fingerprint: fp,
                computed_at: zenpie_x::now_unix_secs(),
                updates: out.clone(),
            };
            let _ = summary.save(&self.dirs.cache);
        }
        Ok(out)
    }

    /// 显式异步同步订阅源索引（`POST /api/v1/plugins/sync`）：
    /// Fresh TTL 内直接跳过（0 网络），过期或 `force = true` 时按 `source_id` 走 Single-Flight + `ETag`。
    pub async fn sync_indexes(
        &self,
        req: &PluginSyncRequest,
    ) -> Result<PluginSyncResponse, GatewayError> {
        let mode = if req.force {
            CacheMode::ForceRefresh
        } else {
            CacheMode::Swr
        };
        let (indexes, sources) = self.indexes_with_mode(req.source.as_deref(), mode).await?;
        let installed = self.installed_ids();
        let mut new = 0usize;
        for (sid, index) in &indexes {
            let seen = discovery::last_seen_state(&self.dirs.state, sid);
            new += discovery::discover(
                sid,
                index,
                &installed,
                &seen,
                host_version(),
                &self.host_policy,
            )
            .into_iter()
            .filter(|d| d.new_in_registry)
            .count();
            if req.mark_seen {
                let ids: Vec<String> = index.plugins.iter().map(|p| p.id.clone()).collect();
                discovery::mark_seen_state(&self.dirs.state, sid, &ids).map_err(de)?;
            }
        }
        let skipped_fresh = sources.iter().filter(|s| s.outcome == "cached").count();
        let synced = sources
            .iter()
            .filter(|s| matches!(s.outcome.as_str(), "fetched" | "not_modified"))
            .count();
        let last_synced_at = sources.iter().filter_map(|s| s.fetched_at).max();
        let any_changed = sources.iter().any(|s| s.outcome == "fetched");

        // 仅在真正有更新正文落盘时广播目录更新，304 与 Fresh 命中不惊动界面重绘（11 规范 §4.1）
        if any_changed {
            let enabled_sources: BTreeSet<String> = self
                .sources()?
                .sources
                .into_iter()
                .filter(|s| s.enabled)
                .map(|s| s.id)
                .collect();
            let _ = self.compute_updates_from_indexes(&indexes, &enabled_sources);
            self.emit(
                "plugin.catalog_updated",
                json!({"new": new, "last_synced_at": last_synced_at, "sources": &sources}),
            );
        }
        Ok(PluginSyncResponse {
            synced,
            skipped_fresh,
            new,
            last_synced_at,
            sources,
        })
    }

    /// 自发现（只展示，绝不自动安装）。兼容旧端点并支持 `cache_mode`（缺省 `ForceRefresh` 保 CLI/既有测试语义）。
    pub async fn discover_with_mode(
        &self,
        source: Option<&str>,
        mark_seen: bool,
        mode: CacheMode,
    ) -> Result<Value, GatewayError> {
        let (indexes, sync) = self.indexes_with_mode(source, mode).await?;
        let installed = self.installed_ids();
        let mut list: Vec<Discovered> = Vec::new();
        for (sid, index) in &indexes {
            let seen = discovery::last_seen_state(&self.dirs.state, sid);
            list.extend(discovery::discover(
                sid,
                index,
                &installed,
                &seen,
                host_version(),
                &self.host_policy,
            ));
            if mark_seen {
                let ids: Vec<String> = index.plugins.iter().map(|p| p.id.clone()).collect();
                discovery::mark_seen_state(&self.dirs.state, sid, &ids).map_err(de)?;
            }
        }
        let new = list.iter().filter(|d| d.new_in_registry).count();
        if mode != CacheMode::CacheOnly {
            self.emit(
                "plugin.index_refreshed",
                json!({"new": new, "sources": &sync}),
            );
        }
        Ok(json!({"plugins": list, "new": new, "sources": sync}))
    }

    /// 自发现（兼容既有调用方签名）。
    pub async fn discover(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<Value, GatewayError> {
        self.discover_with_mode(source, mark_seen, CacheMode::ForceRefresh)
            .await
    }

    /// 已安装插件的更新检查（支持 `cache_mode`；只认最初安装来源）。
    pub async fn check_updates_with_mode(
        &self,
        mode: CacheMode,
    ) -> Result<Vec<UpdateStatus>, GatewayError> {
        let enabled_sources: BTreeSet<String> = self
            .sources()?
            .sources
            .into_iter()
            .filter(|s| s.enabled)
            .map(|s| s.id)
            .collect();
        let (indexes, _) = self.indexes_with_mode(None, mode).await?;
        let out = self.compute_updates_from_indexes(&indexes, &enabled_sources)?;
        if mode != CacheMode::CacheOnly {
            let available = out
                .iter()
                .filter(|u| matches!(u, UpdateStatus::UpdateAvailable { .. }))
                .count();
            self.emit("plugin.updates_checked", json!({"available": available}));
        }
        Ok(out)
    }

    /// 已安装插件的更新检查（兼容既有调用方签名）。
    pub async fn check_updates(&self) -> Result<Vec<UpdateStatus>, GatewayError> {
        self.check_updates_with_mode(CacheMode::ForceRefresh).await
    }
}
