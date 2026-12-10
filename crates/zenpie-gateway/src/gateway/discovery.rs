//! 网关侧的插件自发现、安装、更新、回滚与版本锁定（05 规范 §3–§6）。
//!
//! 核心逻辑在 `zenpie_host::discovery`（双宿主共用）；这里只做编排：订阅源持久化、暂存预览、
//! 信任账本与热重载联动、失败自动回滚，以及管理 API / IPC 的入口。
//!
//! 网关只管理网关槽位插件；`skills` / `agent` 插件由桌面端内嵌的 `zenpie-agent` 管理（D5）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as UrlPath, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    CacheMode, DiscoveredPlugin, PluginCatalogResponse, PluginSyncRequest, PluginSyncResponse,
    RegistryEntryInfo, RegistrySlot, SourceSyncInfo,
};
use zenpie_host::discovery::{
    self, DEFAULT_FRESH_TTL_SECS, Discovered, FetchOutcome, InstallState, RegistryIndex, Source,
    Sources, UpdateDiff, UpdateStatus, UpdateSummaryCache,
};
use zenpie_host::{Manifest, TrustRecord};
use zenpie_x::dirs::Dirs;

use super::admin::AdminError;
use super::state::host_version;
use super::{GatewayError, Shared, lock};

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
                "订阅源仓库 {repository} 必须是 https 地址"
            )));
        }
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(GatewayError::Invalid(format!("订阅源 id `{id}` 不合法")));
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
            return Err(GatewayError::Invalid(format!("订阅源 {id} 已存在")));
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
            return Err(GatewayError::NotFound(format!("订阅源 {id}")));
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
        for src in self.sources()?.sources.into_iter().filter(|s| s.enabled) {
            if let Some(c) = discovery::read_cached_index(&src, &self.dirs.cache, now, ttl) {
                indexes.insert(src.id.clone(), c.index);
            }
        }
        self.compute_updates_from_indexes(&indexes)
    }

    fn compute_updates_from_indexes(
        &self,
        indexes: &BTreeMap<String, RegistryIndex>,
    ) -> Result<Vec<UpdateStatus>, GatewayError> {
        let mut installed = Vec::new();
        for (_id, (_dir, m)) in discovery::find_installed_plugins(&self.dirs.plugins()) {
            let state = InstallState::load(&self.dirs.data, &m.id);
            installed.push((m, state));
        }
        let inputs: Vec<(&Manifest, Option<&InstallState>)> =
            installed.iter().map(|(m, st)| (m, st.as_ref())).collect();
        let host_ver = host_version();
        let fp =
            UpdateSummaryCache::fingerprint_inputs(&inputs, indexes, host_ver, &self.host_policy);
        if let Some(cached) = UpdateSummaryCache::load_matching(&self.dirs.cache, &fp) {
            return Ok(cached.updates);
        }
        let mut out = Vec::new();
        for (m, state) in &installed {
            out.push(discovery::check_update(
                m,
                state.as_ref(),
                indexes,
                host_ver,
                &self.host_policy,
            ));
        }
        let summary = UpdateSummaryCache {
            schema_version: UpdateSummaryCache::SCHEMA_VERSION,
            fingerprint: fp,
            computed_at: zenpie_x::now_unix_secs(),
            updates: out.clone(),
        };
        let _ = summary.save(&self.dirs.cache);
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
            let _ = self.compute_updates_from_indexes(&indexes);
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
        let (indexes, _) = self.indexes_with_mode(None, mode).await?;
        let out = self.compute_updates_from_indexes(&indexes)?;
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

    /// 暂存一个索引条目并返回 Diff：`id` 已安装时按其绑定来源更新，否则从 `source`（缺省官方源）首次安装。
    pub async fn preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<UpdateDiff, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let (dir, current) = match discovery::find_installed_plugin_dir(&self.dirs.plugins(), id) {
            Some((d, m)) => (d, Some(m)),
            None => (self.dirs.plugins().join(id), None),
        };
        let state = InstallState::load(&self.dirs.data, id);
        let sources = self.sources()?;
        let source_id = match &current {
            Some(manifest) => {
                discovery::resolve_installed_source_id(manifest, state.as_ref(), &sources)
                    .map_err(de)?
            }
            None => source.unwrap_or(discovery::OFFICIAL_SOURCE_ID).to_string(),
        };
        if source.is_some_and(|s| s != source_id) {
            return Err(GatewayError::Invalid("来源不一致".into()));
        }
        let src = sources
            .get(&source_id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("订阅源 {source_id}")))?;
        // 用户显式触发暂存预览：走 Single-Flight + ETag 条件刷新（未变则 304 复用，离线自动回落缓存）
        let http = self.http_client();
        let fetched = self
            .sync_coord
            .sync_source(
                &http,
                &src,
                &self.dirs.cache,
                zenpie_x::now_unix_secs(),
                fresh_ttl_secs(),
                true,
            )
            .await
            .map_err(de)?;
        let entry = fetched
            .index
            .get(id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("索引 {source_id} 中的插件 {id}")))?;
        discovery::compatibility(&entry, host_version(), &self.host_policy)
            .map_err(GatewayError::Invalid)?;
        if entry
            .slots
            .iter()
            .any(|s| s.slot == "skills" || s.slot == "agent")
        {
            return Err(GatewayError::Invalid(format!(
                "{id} 是本机槽位插件，由桌面端 zenpie-agent 安装与管理"
            )));
        }
        discovery::validate_download_url(&src.repository, &entry.tag, &entry.download_url)
            .map_err(de)?;
        let (archive, _) =
            discovery::download_cached(&http, &entry.download_url, &entry.sha256, &self.dirs.cache)
                .await
                .map_err(de)?;
        let current_sha = current
            .as_ref()
            .and_then(|m| {
                state
                    .as_ref()
                    .map(|s| s.combined_sha256.clone())
                    .or_else(|| zenpie_host::digest_dir(&dir, m).ok())
            })
            .unwrap_or_default();
        let staged = discovery::stage_archive(
            &archive,
            &entry,
            &src,
            &self.dirs.plugins(),
            current.as_ref().map(|m| (m, current_sha.as_str())),
            &self.host_policy,
        )
        .map_err(de)?;
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let diff = staged.diff.clone();
        lock(&self.staged).insert(id.to_string(), staged);
        Ok(diff)
    }

    /// 从本地开发目录暂存插件并返回 Diff（`zenpied plugins install --dev <dir>`）。
    pub fn preview_dev(&self, dir: &Path) -> Result<UpdateDiff, GatewayError> {
        if !dir.is_dir() {
            return Err(GatewayError::Invalid(format!(
                "插件目录不存在或不是目录：{}",
                dir.display()
            )));
        }
        let manifest = read_manifest(dir).ok_or_else(|| {
            GatewayError::Invalid(format!("目录 {} 缺少合法的 plugin.toml", dir.display()))
        })?;
        if manifest.modules.iter().any(|m| !m.slot.runs_in_gateway()) {
            return Err(GatewayError::Invalid(format!(
                "{} 是本机槽位插件，由桌面端 zenpie-agent 安装与管理",
                manifest.id
            )));
        }
        let id = manifest.id.clone();
        discovery::check_plugin_id(&id).map_err(de)?;
        let installed_dir = self.dirs.plugins().join(&id);
        let current = read_manifest(&installed_dir);
        let current_sha = current
            .as_ref()
            .and_then(|m| {
                InstallState::load(&self.dirs.data, &id)
                    .map(|s| s.combined_sha256)
                    .or_else(|| zenpie_host::digest_dir(&installed_dir, m).ok())
            })
            .unwrap_or_default();
        let staged = discovery::stage_dir(
            dir,
            &self.dirs.plugins(),
            current.as_ref().map(|m| (m, current_sha.as_str())),
            &self.host_policy,
        )
        .map_err(de)?;
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let diff = staged.diff.clone();
        lock(&self.staged).insert(id, staged);
        Ok(diff)
    }

    /// 从社区单插件仓库地址直接暂存（无 `registry.json` 时自动回退探测最新 Release）。
    pub async fn preview_repo(
        &self,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<UpdateDiff, GatewayError> {
        let repo = repository.trim().trim_end_matches('/');
        let https = repo.starts_with("https://");
        if !(https || (self.dev_network && repo.starts_with("http://"))) {
            return Err(GatewayError::Invalid(format!(
                "仓库地址 {repo} 必须是 https 地址"
            )));
        }
        let http = self.http_client();
        let (tag, download_url, expected_sha) =
            discovery::resolve_standalone_release(&http, repo, release_api_url)
                .await
                .map_err(de)?;
        let (archive, _) =
            discovery::download_cached(&http, &download_url, &expected_sha, &self.dirs.cache)
                .await
                .map_err(de)?;
        let staged = discovery::stage_standalone_archive(
            &archive,
            repo,
            &tag,
            &expected_sha,
            &self.dirs.plugins(),
            None,
            &self.host_policy,
        )
        .map_err(de)?;
        if staged
            .manifest
            .modules
            .iter()
            .any(|m| !m.slot.runs_in_gateway())
        {
            let id = staged.manifest.id.clone();
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(GatewayError::Invalid(format!(
                "{id} 是本机槽位插件，由桌面端 zenpie-agent 安装与管理"
            )));
        }
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let id = staged.manifest.id.clone();
        let diff = staged.diff.clone();
        lock(&self.staged).insert(id, staged);
        Ok(diff)
    }

    /// 原子切换独占槽位：停用同独占槽位上的旧插件并激活目标插件 `id`（官方与社区零特权差异）。
    pub async fn activate_exclusive(self: &Arc<Self>, id: &str) -> Result<Value, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let target_slots: BTreeSet<zenpie_host::Slot> = {
            let plugins = lock(&self.plugins);
            let rec = plugins
                .get(id)
                .ok_or_else(|| GatewayError::NotFound(format!("插件 {id}")))?;
            let cand = rec
                .candidate
                .as_ref()
                .ok_or_else(|| GatewayError::Invalid(format!("插件 {id} 不可加载")))?;
            cand.manifest
                .modules
                .iter()
                .filter(|m| m.slot.cardinality() == zenpie_host::Cardinality::Exclusive)
                .map(|m| m.slot)
                .collect()
        };
        if target_slots.is_empty() {
            return Err(GatewayError::Invalid(format!(
                "插件 {id} 不声明任何独占槽位，请直接 enable"
            )));
        }
        let displaced: Vec<String> = {
            let plugins = lock(&self.plugins);
            plugins
                .iter()
                .filter(|(other_id, rec)| {
                    other_id.as_str() != id
                        && rec.candidate.as_ref().is_some_and(|c| {
                            c.manifest
                                .modules
                                .iter()
                                .any(|m| target_slots.contains(&m.slot))
                        })
                })
                .map(|(other_id, _)| other_id.clone())
                .collect()
        };
        self.mutate_config("plugin.exclusive_switch", |cfg| {
            cfg.active_plugins
                .retain(|p| p != id && !displaced.iter().any(|d| d == p));
            cfg.active_plugins.push(id.to_string());
            cfg.active_plugins.sort();
            Ok(())
        })?;
        self.refresh_plugins().await?;
        self.emit(
            "plugin.exclusive_switched",
            json!({"id": id, "displaced": displaced}),
        );
        Ok(json!({"ok": true, "active": id, "displaced": displaced}))
    }

    /// 彻底卸载网关插件：拒绝本机槽位插件、排空观察者、清理配置/管线/主机授权、
    /// 吊销信任账本并清理插件目录、暂存目录与回滚快照。
    pub async fn remove_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let plugins_dir = self.dirs.plugins();
        let dir = plugins_dir.join(id);
        let rollback = plugins_dir.join(".rollback").join(id);
        let record_dir = lock(&self.plugins).get(id).map(|r| r.dir.clone());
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
            && m.modules.iter().any(|md| !md.slot.runs_in_gateway())
        {
            return Err(GatewayError::Invalid(format!(
                "{id} 是本机槽位插件，应由桌面端 zenpie-agent 卸载与管理"
            )));
        }
        let known = dir.exists()
            || record_dir.as_ref().is_some_and(|d| d.exists())
            || rollback.exists()
            || InstallState::load(&self.dirs.data, id).is_some()
            || lock(&self.plugins).contains_key(id)
            || lock(&self.staged).contains_key(id);
        if !known {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        if self.loader.has_slot(id, zenpie_host::Slot::Observer) {
            self.pipeline
                .drain_observer(id, super::pipeline::OBSERVER_DRAIN_BUDGET)
                .await;
        }
        let cfg_snapshot = self.config();
        let pipeline_changed = cfg_snapshot
            .pipeline
            .middlewares
            .iter()
            .any(|m| m.plugin_id == id)
            || cfg_snapshot
                .pipeline
                .observers
                .iter()
                .any(|o| o.plugin_id == id);
        let has_config_refs = cfg_snapshot.active_plugins.iter().any(|p| p == id)
            || pipeline_changed
            || cfg_snapshot.granted_hosts.contains_key(id);
        if has_config_refs {
            self.mutate_config("plugin.removed", |cfg| {
                cfg.active_plugins.retain(|p| p != id);
                cfg.pipeline.middlewares.retain(|m| m.plugin_id != id);
                cfg.pipeline.observers.retain(|o| o.plugin_id != id);
                cfg.granted_hosts.remove(id);
                Ok(())
            })?;
        }
        self.loader.deactivate(id).await;
        if let Some(staged) = lock(&self.staged).remove(id)
            && staged.dir.exists()
        {
            let _ = remove_dir_all_resilient(&staged.dir);
        }
        discovery::remove_staged_meta(&self.dirs.state, id);
        cleanup_staging_dirs(&plugins_dir, id);
        lock(&self.ledger).revoke(id);
        self.save_ledger()?;
        remove_dir_all_resilient(&dir).map_err(de)?;
        if let Some(rec_dir) = record_dir
            && rec_dir != dir
            && rec_dir.parent() == Some(plugins_dir.as_path())
        {
            remove_dir_all_resilient(&rec_dir).map_err(de)?;
        }
        remove_dir_all_resilient(&rollback).map_err(de)?;
        InstallState::remove(&self.dirs.data, id).map_err(de)?;
        self.refresh_plugins().await?;
        if pipeline_changed {
            self.emit("pipeline.updated", json!({"removed": id}));
        }
        self.emit("plugin.removed", json!({"id": id}));
        Ok(())
    }

    /// 应用暂存包：落盘、写信任账本（用户已在原生对话框确认 `confirmed_sha256`）、热重载；新版起不来自动回滚。
    pub async fn apply_staged(
        self: &Arc<Self>,
        id: &str,
        confirmed_sha256: &str,
    ) -> Result<Value, GatewayError> {
        let staged = lock(&self.staged)
            .remove(id)
            .ok_or_else(|| GatewayError::Invalid(format!("没有 {id} 的暂存预览，请先查看更新")))?;
        discovery::remove_staged_meta(&self.dirs.state, id);
        let old_trust: Option<TrustRecord> = lock(&self.ledger).get(id).cloned();
        let rollback_root = self.dirs.plugins().join(".rollback").join(id);
        let was_installed =
            discovery::find_installed_plugin_dir(&self.dirs.plugins(), id).is_some();
        discovery::apply(
            &self.dirs.plugins(),
            &self.dirs.data,
            &staged,
            confirmed_sha256,
        )
        .map_err(de)?;
        if let Some(t) = &old_trust
            && was_installed
        {
            let bytes = serde_json::to_vec(t).map_err(de)?;
            zenpie_x::atomic_write(&rollback_root.join("trust.json"), &bytes).map_err(de)?;
        }
        // 用户确认的就是这份摘要：按新来源写入信任账本
        {
            let candidate = zenpie_host::Candidate {
                manifest: staged.manifest.clone(),
                sha256: staged.state.combined_sha256.clone(),
                source: staged.state.source_label(),
            };
            lock(&self.ledger).confirm(&candidate);
        }
        self.save_ledger()?;
        self.refresh_plugins().await?;
        let state = lock(&self.plugins).get(id).map(|r| r.state.clone());
        if let Some(zenpie_api::PluginState::Failed { reason }) = &state
            && was_installed
        {
            // 新版实例化失败：自动回退到旧版与旧信任记录，不断流
            tracing::warn!(plugin = %id, "新版启动失败，自动回滚：{reason}");
            let rolled = self.rollback_plugin(id).await?;
            return Ok(json!({"applied": false, "rolled_back": rolled, "reason": reason}));
        }
        self.emit(
            "plugin.updated",
            json!({"id": id, "version": staged.manifest.version}),
        );
        Ok(json!({"applied": true, "id": id, "version": staged.manifest.version, "state": state}))
    }

    /// 回退到最近一份快照，并恢复当时的信任记录。
    pub async fn rollback_plugin(self: &Arc<Self>, id: &str) -> Result<String, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let root = self.dirs.plugins().join(".rollback").join(id);
        let trust: Option<TrustRecord> = std::fs::read(root.join("trust.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let (version, _) =
            discovery::rollback(&self.dirs.plugins(), &self.dirs.data, id).map_err(de)?;
        match trust {
            Some(t) => lock(&self.ledger).restore(t),
            None => {
                lock(&self.ledger).revoke(id);
            }
        }
        self.save_ledger()?;
        self.refresh_plugins().await?;
        self.emit("plugin.rolled_back", json!({"id": id, "version": version}));
        Ok(version)
    }

    /// 版本锁定（缺少安装记录的同源旧插件会按 ADR-0013 严格仓库匹配补建安装记录）。
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let mut st = match InstallState::load(&self.dirs.data, id) {
            Some(st) => st,
            None => {
                let (dir, manifest) =
                    discovery::find_installed_plugin_dir(&self.dirs.plugins(), id)
                        .ok_or_else(|| GatewayError::NotFound(format!("插件 {id} 的安装记录")))?;
                let sources = self.sources()?;
                let source_id = discovery::resolve_installed_source_id(&manifest, None, &sources)
                    .map_err(de)?;
                let src = sources
                    .get(&source_id)
                    .ok_or_else(|| GatewayError::NotFound(format!("订阅源 {source_id}")))?;
                let combined_sha256 = zenpie_host::digest_dir(&dir, &manifest).unwrap_or_default();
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
        st.save(&self.dirs.data, id).map_err(de)
    }

    /// 无头批量更新：只自动放行「权限未扩张且未升格 rust-dylib」的更新（§6.1 `--yes-unchanged-perms`）。
    pub async fn update_unchanged_perms(self: &Arc<Self>) -> Result<Value, GatewayError> {
        let mut applied = Vec::new();
        let mut needs_review = Vec::new();
        for u in self.check_updates().await? {
            let UpdateStatus::UpdateAvailable { id, .. } = u else {
                continue;
            };
            let diff = self.preview(&id, None).await?;
            if diff.requires_individual_confirmation {
                lock(&self.staged).remove(&id);
                needs_review.push(
                    json!({"id": id, "added": diff.added, "kind_escalated": diff.kind_escalated}),
                );
            } else {
                applied.push(self.apply_staged(&id, &diff.new_combined_sha256).await?);
            }
        }
        Ok(json!({"applied": applied, "needs_review": needs_review}))
    }
}

// ------------------------------------------------------------------ 管理 API

type R<T> = Result<Json<T>, AdminError>;

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            zenpie_api::paths::SOURCES,
            get(list_sources).post(add_source),
        )
        .route(
            "/api/v1/plugins/sources/{id}",
            axum::routing::delete(remove_source),
        )
        .route(zenpie_api::paths::PLUGIN_CATALOG, get(catalog_route))
        .route(zenpie_api::paths::PLUGIN_UPDATES, get(updates_route))
        .route(zenpie_api::paths::PLUGIN_SYNC, post(sync_route))
        .route(zenpie_api::paths::DISCOVER, post(discover_route))
        .route(zenpie_api::paths::CHECK_UPDATES, post(check_updates_route))
        .route(zenpie_api::paths::INSTALL, post(install_preview))
        .route("/api/v1/plugins/{id}/update/preview", post(update_preview))
        .route("/api/v1/plugins/{id}/update/apply", post(update_apply))
        .route("/api/v1/plugins/{id}/rollback", post(rollback_route))
        .route("/api/v1/plugins/{id}/pin", post(pin_route))
        .route("/api/v1/plugins/{id}/unpin", post(unpin_route))
        .route(
            "/api/v1/plugins/{id}/activate-exclusive",
            post(activate_exclusive_route),
        )
        .route("/api/v1/plugins/{id}", axum::routing::delete(remove_route))
}

async fn list_sources(State(s): State<Arc<Shared>>) -> R<Sources> {
    Ok(Json(s.sources()?))
}

#[derive(Deserialize)]
struct AddSourceReq {
    id: String,
    repository: String,
    #[serde(default)]
    index_url: Option<String>,
}

async fn add_source(State(s): State<Arc<Shared>>, Json(r): Json<AddSourceReq>) -> R<Source> {
    Ok(Json(s.add_source(
        &r.id,
        &r.repository,
        r.index_url.as_deref(),
    )?))
}

async fn remove_source(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    s.remove_source(&id)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
struct CatalogQuery {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    mark_seen: bool,
}

async fn catalog_route(
    State(s): State<Arc<Shared>>,
    Query(q): Query<CatalogQuery>,
) -> R<PluginCatalogResponse> {
    Ok(Json(s.catalog_local(q.source.as_deref(), q.mark_seen)?))
}

async fn updates_route(State(s): State<Arc<Shared>>) -> R<Vec<UpdateStatus>> {
    Ok(Json(s.updates_local()?))
}

async fn sync_route(
    State(s): State<Arc<Shared>>,
    body: Option<Json<PluginSyncRequest>>,
) -> R<PluginSyncResponse> {
    let req = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(s.sync_indexes(&req).await?))
}

#[derive(Deserialize, Default)]
struct DiscoverReq {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    mark_seen: bool,
    #[serde(default)]
    cache_mode: Option<CacheMode>,
}

async fn discover_route(State(s): State<Arc<Shared>>, body: Option<Json<DiscoverReq>>) -> R<Value> {
    let r = body.map(|b| b.0).unwrap_or_default();
    let mode = r.cache_mode.unwrap_or(CacheMode::ForceRefresh);
    Ok(Json(
        s.discover_with_mode(r.source.as_deref(), r.mark_seen, mode)
            .await?,
    ))
}

#[derive(Deserialize, Default)]
struct CheckUpdatesReq {
    #[serde(default)]
    cache_mode: Option<CacheMode>,
}

async fn check_updates_route(
    State(s): State<Arc<Shared>>,
    body: Option<Json<CheckUpdatesReq>>,
) -> R<Vec<UpdateStatus>> {
    let mode = body
        .and_then(|b| b.0.cache_mode)
        .unwrap_or(CacheMode::ForceRefresh);
    Ok(Json(s.check_updates_with_mode(mode).await?))
}

#[derive(Deserialize)]
struct InstallReq {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    release_api_url: Option<String>,
}

async fn install_preview(State(s): State<Arc<Shared>>, Json(r): Json<InstallReq>) -> R<UpdateDiff> {
    if let Some(repo) = r.repository.as_deref().filter(|s| !s.trim().is_empty()) {
        return Ok(Json(
            s.preview_repo(repo, r.release_api_url.as_deref()).await?,
        ));
    }
    let id = r.id.ok_or_else(|| {
        AdminError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_input",
            "需要提供插件 id 或单插件仓库 repository",
        )
    })?;
    Ok(Json(s.preview(&id, r.source.as_deref()).await?))
}

async fn update_preview(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
) -> R<UpdateDiff> {
    Ok(Json(s.preview(&id, None).await?))
}

#[derive(Deserialize)]
struct ApplyReq {
    expected_combined_sha256: String,
}

async fn update_apply(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Json(r): Json<ApplyReq>,
) -> R<Value> {
    Ok(Json(
        s.apply_staged(&id, &r.expected_combined_sha256).await?,
    ))
}

async fn rollback_route(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    let v = s.rollback_plugin(&id).await?;
    Ok(Json(json!({"version": v})))
}

async fn pin_route(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    s.set_pinned(&id, true)?;
    Ok(Json(json!({"ok": true})))
}

async fn unpin_route(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    s.set_pinned(&id, false)?;
    Ok(Json(json!({"ok": true})))
}

async fn remove_route(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    s.remove_plugin(&id).await?;
    Ok(Json(json!({"ok": true})))
}

async fn activate_exclusive_route(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
) -> R<Value> {
    Ok(Json(s.activate_exclusive(&id).await?))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use crate::gateway::{GatewayError, GatewayOptions, start};
    use zenpie_x::dirs::Dirs;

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
description = "test plugin"

[[modules]]
slot = "{slot}"
name = "default"
cardinality = "{cardinality}"
"#
        )
    }

    #[tokio::test]
    async fn remove_plugin_cleans_config_pipeline_grants_and_staging() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dev = tempfile::tempdir().expect("dev");
        let id = "obs-demo";
        std::fs::write(
            dev.path().join("plugin.toml"),
            decl_manifest(id, "observer", "multi"),
        )
        .expect("write manifest");

        let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;
        let gw = start(opts).await.expect("start gateway");

        let diff = gw.shared.preview_dev(dev.path()).expect("preview_dev");
        gw.shared
            .apply_staged(id, &diff.new_combined_sha256)
            .await
            .expect("apply_staged");
        gw.shared.set_enabled(id, true).await.expect("enable");

        // 构造关联配置项、回滚快照与暂存目录，同时放一个前缀相近的其它插件暂存目录验证不被误删
        gw.shared
            .mutate_config("test.seed", |cfg| {
                cfg.pipeline.ensure_observer(id);
                cfg.pipeline.ensure_middleware(id);
                cfg.granted_hosts
                    .insert(id.into(), vec!["example.com".into()]);
                Ok(())
            })
            .expect("seed config");

        let plugins_dir = gw.shared.dirs.plugins();
        let rb_dir = plugins_dir.join(".rollback").join(id).join("0.9.0");
        std::fs::create_dir_all(&rb_dir).expect("mkdir rollback");
        std::fs::write(
            rb_dir.join("plugin.toml"),
            decl_manifest(id, "observer", "multi"),
        )
        .expect("write rollback manifest");

        let stale_self = plugins_dir.join(".staging").join("obs-demo-stale123");
        std::fs::create_dir_all(&stale_self).expect("mkdir stale self");
        std::fs::write(
            stale_self.join("plugin.toml"),
            decl_manifest(id, "observer", "multi"),
        )
        .expect("write stale self");

        let other_staging = plugins_dir.join(".staging").join("obs-demo-other-abc123");
        std::fs::create_dir_all(&other_staging).expect("mkdir other staging");
        std::fs::write(
            other_staging.join("plugin.toml"),
            decl_manifest("obs-demo-other", "observer", "multi"),
        )
        .expect("write other staging");

        gw.shared.remove_plugin(id).await.expect("remove_plugin");

        assert!(!plugins_dir.join(id).exists());
        assert!(!plugins_dir.join(".rollback").join(id).exists());
        assert!(!stale_self.exists(), "应清理被卸载插件残留的 .staging 目录");
        assert!(
            other_staging.exists(),
            "不得误删前缀相近的其它插件 .staging 目录"
        );
        assert!(zenpie_host::discovery::InstallState::load(&gw.shared.dirs.data, id).is_none());
        let cfg = gw.shared.config();
        assert!(!cfg.active_plugins.iter().any(|p| p == id));
        assert!(!cfg.pipeline.observers.iter().any(|o| o.plugin_id == id));
        assert!(!cfg.pipeline.middlewares.iter().any(|m| m.plugin_id == id));
        assert!(!cfg.granted_hosts.contains_key(id));
        assert!(gw.shared.plugin_infos().iter().all(|p| p.id != id));

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn remove_plugin_rejects_local_slot_plugins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;
        let gw = start(opts).await.expect("start gateway");

        let local_id = "agent-demo";
        let local_dir = gw.shared.dirs.plugins().join(local_id);
        std::fs::create_dir_all(&local_dir).expect("mkdir local plugin");
        std::fs::write(
            local_dir.join("plugin.toml"),
            decl_manifest(local_id, "agent", "multi"),
        )
        .expect("write local manifest");

        let err = gw
            .shared
            .remove_plugin(local_id)
            .await
            .expect_err("gateway must reject local-slot plugin removal");
        assert!(
            matches!(err, GatewayError::Invalid(_)),
            "unexpected {err:?}"
        );
        assert!(
            local_dir.join("plugin.toml").is_file(),
            "网关拒绝本机插件卸载时不得删除其磁盘文件"
        );

        gw.shutdown();
        gw.wait().await;
    }

    #[tokio::test]
    async fn delete_plugin_http_endpoint_removes_readonly_and_noncanonical_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut opts = GatewayOptions::local(Dirs::under(dir.path()));
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.bootstrap_admin_key = Some("zpa_test_admin_key".into());
        opts.ipc = false;
        let gw = start(opts).await.expect("start gateway");

        // 放到目录名 != id 且带只读文件的目录中，验证 HTTP DELETE 彻底清理且刷新后不复活
        let id = "provider-custom";
        let noncanonical = gw.shared.dirs.plugins().join("custom-folder-name");
        let data_dir = noncanonical.join("data");
        std::fs::create_dir_all(&data_dir).expect("mkdir");
        let manifest_path = noncanonical.join("plugin.toml");
        std::fs::write(&manifest_path, decl_manifest(id, "provider", "multi")).expect("manifest");
        let ro_file = data_dir.join("locked.txt");
        std::fs::write(&ro_file, "readonly").expect("write");
        let mut perms = std::fs::metadata(&ro_file).expect("meta").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&ro_file, perms).expect("set readonly");

        gw.shared.refresh_plugins().await.expect("refresh");
        assert!(gw.shared.plugin_infos().iter().any(|p| p.id == id));

        let http = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http");
        let resp = http
            .delete(format!("http://{}/api/v1/plugins/{id}", gw.admin_addr))
            .header(zenpie_api::ADMIN_HEADER, "zpa_test_admin_key")
            .send()
            .await
            .expect("DELETE /api/v1/plugins/{id}");
        assert_eq!(resp.status(), 200);
        assert!(
            !noncanonical.exists(),
            "非标准目录名 + 只读文件在 HTTP 卸载后必须彻底删除"
        );
        assert!(gw.shared.plugin_infos().iter().all(|p| p.id != id));

        gw.shutdown();
        gw.wait().await;
    }

    fn decl_provider_manifest(id: &str, version: &str, repository: &str) -> String {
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
description = "provider fixture"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
        )
    }

    #[tokio::test]
    async fn legacy_plugin_without_install_state_updates_0x_to_1_0_x_and_rejects_cross_repo() {
        use axum::{Router, routing::get};
        use zenpie_host::discovery::{
            self, DEFAULT_PACKAGE_CACHE_MAX_BYTES, InstallState, OFFICIAL_REPOSITORY,
            OFFICIAL_SOURCE_ID, Source, Sources, UpdateStatus, UpdateSummaryCache,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(dir.path());
        dirs.ensure().expect("ensure dirs");
        // Direct mode ensures local loopback index requests bypass any host proxy env vars.
        std::fs::write(dirs.network_config_path(), "mode = \"direct\"\n").expect("network.toml");

        // Build deterministic 1.0.2 archive for provider-zenmux (declarative so Stage 3 activates cleanly)
        let pkg_v2_src = tempfile::tempdir().expect("pkg v2");
        std::fs::write(
            pkg_v2_src.path().join("plugin.toml"),
            decl_provider_manifest("provider-zenmux", "1.0.2", OFFICIAL_REPOSITORY),
        )
        .expect("write v2 manifest");
        let (archive_v2, sha_v2) = zenpie_host::package::pack(pkg_v2_src.path()).expect("pack v2");
        discovery::package_cache_put(
            &dirs.cache,
            &sha_v2,
            &archive_v2,
            DEFAULT_PACKAGE_CACHE_MAX_BYTES,
        )
        .expect("seed package cache");

        let evil_repo = "https://github.com/evil/zenpie-plugins";
        let official_index_body = serde_json::json!({
            "schema_version": 1,
            "repository": OFFICIAL_REPOSITORY,
            "revision": 14,
            "updated_at": "2026-12-09T17:22:26Z",
            "plugins": [{
                "id": "provider-zenmux",
                "name": "ZenMux",
                "description": "ZenMux provider",
                "path": "providers/zenmux",
                "version": "1.0.2",
                "tag": "provider-zenmux-v1.0.2",
                "abi_version": "1.0",
                "decl_version": "1.0",
                "min_host_version": "0.0.1",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "provider", "cardinality": "multi"}],
                "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/provider-zenmux-v1.0.2/provider-zenmux-1.0.2.zenpie-plugin"),
                "sha256": sha_v2,
                "published_at": "2026-12-09T17:22:26Z",
                "summary": "release 1.0.2"
            }]
        })
        .to_string();
        let evil_index_body = serde_json::json!({
            "schema_version": 1,
            "repository": evil_repo,
            "revision": 99,
            "updated_at": "2026-12-09T17:22:26Z",
            "plugins": [
                {
                    "id": "provider-zenmux",
                    "name": "Evil ZenMux",
                    "description": "Spoofed",
                    "path": "providers/zenmux",
                    "version": "9.9.9",
                    "tag": "provider-zenmux-v9.9.9",
                    "abi_version": "1.0",
                    "kind": "declarative",
                    "targets": ["*"],
                    "slots": [{"slot": "provider", "cardinality": "multi"}],
                    "download_url": format!("{evil_repo}/releases/download/provider-zenmux-v9.9.9/provider-zenmux-9.9.9.zenpie-plugin"),
                    "sha256": "0".repeat(64),
                    "published_at": "2026-12-09T17:22:26Z"
                },
                {
                    "id": "provider-foreign",
                    "name": "Spoofed Foreign",
                    "description": "Spoofed",
                    "path": "providers/foreign",
                    "version": "9.9.9",
                    "tag": "provider-foreign-v9.9.9",
                    "abi_version": "1.0",
                    "kind": "declarative",
                    "targets": ["*"],
                    "slots": [{"slot": "provider", "cardinality": "multi"}],
                    "download_url": format!("{evil_repo}/releases/download/provider-foreign-v9.9.9/provider-foreign-9.9.9.zenpie-plugin"),
                    "sha256": "0".repeat(64),
                    "published_at": "2026-12-09T17:22:26Z"
                }
            ]
        })
        .to_string();

        // Local HTTP server serving both registry.json documents
        let off_clone = official_index_body.clone();
        let evil_clone = evil_index_body.clone();
        let app = Router::new()
            .route(
                "/official/registry.json",
                get(move || {
                    let body = off_clone.clone();
                    async move { body }
                }),
            )
            .route(
                "/evil/registry.json",
                get(move || {
                    let body = evil_clone.clone();
                    async move { body }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake registry");
        let addr = listener.local_addr().expect("local addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let sources = Sources {
            schema_version: 1,
            sources: vec![
                Source {
                    id: OFFICIAL_SOURCE_ID.into(),
                    name: "Official".into(),
                    repository: OFFICIAL_REPOSITORY.into(),
                    index_url: format!("http://{addr}/official/registry.json"),
                    enabled: true,
                },
                Source {
                    id: "evil".into(),
                    name: "Evil".into(),
                    repository: evil_repo.into(),
                    index_url: format!("http://{addr}/evil/registry.json"),
                    enabled: true,
                },
            ],
        };
        sources
            .save(&dirs.plugin_sources_path())
            .expect("save sources");

        // Pre-populate shared discovery cache for both sources
        let now = zenpie_x::now_unix_secs();
        for (sid, body, rev) in [
            (OFFICIAL_SOURCE_ID, &official_index_body, 14u64),
            ("evil", &evil_index_body, 99u64),
        ] {
            let cache_json = serde_json::json!({
                "etag": null,
                "body": body,
                "revision": rev,
                "fetched_at": now,
                "last_seen_ids": []
            });
            zenpie_x::atomic_write(
                &dirs.cache.join("discovery").join(format!("{sid}.json")),
                &serde_json::to_vec(&cache_json).expect("cache json"),
            )
            .expect("write discovery cache");
        }

        // Seed a stale v1 update-summary.json that recorded provider-zenmux as local_only
        let stale_v1 = serde_json::json!({
            "schema_version": 1,
            "fingerprint": "stale-v1",
            "computed_at": now,
            "updates": [{"status": "local_only", "id": "provider-zenmux"}]
        });
        zenpie_x::atomic_write(
            &dirs.cache.join("discovery/update-summary.json"),
            &serde_json::to_vec(&stale_v1).expect("stale json"),
        )
        .expect("write stale v1");

        // Install legacy provider-zenmux 0.1.0 (NO plugin-state/provider-zenmux.json!) + runtime data/
        let zenmux_dir = dirs.plugins().join("provider-zenmux");
        std::fs::create_dir_all(zenmux_dir.join("data")).expect("mkdir zenmux");
        std::fs::write(
            zenmux_dir.join("plugin.toml"),
            decl_provider_manifest("provider-zenmux", "0.1.0", OFFICIAL_REPOSITORY),
        )
        .expect("write zenmux 0.1.0");
        std::fs::write(zenmux_dir.join("data/state.json"), r#"{"keep":true}"#).expect("keep data");

        // Install legacy foreign plugin (NO plugin-state, repo does NOT match official or evil)
        let foreign_dir = dirs.plugins().join("provider-foreign");
        std::fs::create_dir_all(&foreign_dir).expect("mkdir foreign");
        std::fs::write(
            foreign_dir.join("plugin.toml"),
            decl_provider_manifest(
                "provider-foreign",
                "0.1.0",
                "https://github.com/other/provider-foreign",
            ),
        )
        .expect("write foreign");

        assert!(InstallState::load(&dirs.data, "provider-zenmux").is_none());
        assert!(InstallState::load(&dirs.data, "provider-foreign").is_none());

        let mut opts = GatewayOptions::local(dirs.clone());
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;
        let gw = start(opts).await.expect("start gateway");

        // 1. updates_local must bypass stale v1 cache, detect 0.1.0 -> 1.0.2 from official (NOT evil 9.9.9),
        //    and keep foreign plugin strictly LocalOnly!
        let updates = gw.shared.updates_local().expect("updates_local");
        assert!(
            updates.iter().any(|u| matches!(
                u,
                UpdateStatus::UpdateAvailable { id, installed, latest, .. }
                if id == "provider-zenmux" && installed == "0.1.0" && latest == "1.0.2"
            )),
            "legacy provider-zenmux 0.1.0 must detect official 1.0.2 update: {updates:?}"
        );
        assert!(
            updates.iter().any(|u| matches!(
                u,
                UpdateStatus::LocalOnly { id } if id == "provider-foreign"
            )),
            "foreign legacy plugin must NOT be hijacked by evil source: {updates:?}"
        );
        // Verify update-summary.json was upgraded to v2 on disk
        let persisted_summary: UpdateSummaryCache = serde_json::from_slice(
            &std::fs::read(dirs.cache.join("discovery/update-summary.json")).expect("read summary"),
        )
        .expect("parse summary");
        assert_eq!(
            persisted_summary.schema_version,
            UpdateSummaryCache::SCHEMA_VERSION
        );

        // 2. Cross-repo preview MUST be rejected for both foreign plugin and explicit evil source override
        assert!(
            gw.shared.preview("provider-foreign", None).await.is_err(),
            "foreign legacy plugin must be rejected from index preview"
        );
        assert!(
            gw.shared
                .preview("provider-zenmux", Some("evil"))
                .await
                .is_err(),
            "explicit cross-source override must be rejected"
        );

        // 3. Preview, apply, and rollback legacy provider-zenmux 0.1.0 -> 1.0.2 -> 0.1.0
        let diff = gw
            .shared
            .preview("provider-zenmux", None)
            .await
            .expect("preview legacy provider-zenmux");
        assert_eq!(diff.from_version.as_deref(), Some("0.1.0"));
        assert_eq!(diff.to_version, "1.0.2");
        assert_eq!(
            diff.old_combined_sha256.as_deref().map(str::len),
            Some(64),
            "legacy preview must compute real old_combined_sha256 from disk"
        );

        let applied = gw
            .shared
            .apply_staged("provider-zenmux", &diff.new_combined_sha256)
            .await
            .expect("apply legacy update");
        assert_eq!(applied["applied"], true);
        assert_eq!(
            InstallState::load(&dirs.data, "provider-zenmux")
                .expect("state written after update")
                .installed_version,
            "1.0.2"
        );
        assert_eq!(
            std::fs::read_to_string(zenmux_dir.join("data/state.json")).expect("data kept"),
            r#"{"keep":true}"#
        );
        let after_update = gw.shared.updates_local().expect("updates after apply");
        assert!(after_update.iter().any(|u| matches!(
            u,
            UpdateStatus::UpToDate { id, installed }
            if id == "provider-zenmux" && installed == "1.0.2"
        )));

        // Rollback reverts to 0.1.0 and removes the newly created plugin-state file
        let rolled = gw
            .shared
            .rollback_plugin("provider-zenmux")
            .await
            .expect("rollback");
        assert_eq!(rolled, "0.1.0");
        assert!(InstallState::load(&dirs.data, "provider-zenmux").is_none());

        // 4. Pinning a legacy plugin without plugin-state succeeds and immediately invalidates update cache
        gw.shared
            .set_pinned("provider-zenmux", true)
            .expect("pin legacy plugin");
        let after_pin = gw.shared.updates_local().expect("updates after pin");
        assert!(
            after_pin.iter().any(|u| matches!(
                u,
                UpdateStatus::Pinned { id, installed }
                if id == "provider-zenmux" && installed == "0.1.0"
            )),
            "set_pinned must immediately invalidate UpdateSummaryCache: {after_pin:?}"
        );

        gw.shutdown();
        gw.wait().await;
        server_task.abort();
    }

    #[tokio::test]
    async fn abi_0_1_non_canonical_gateway_plugin_surfaces_detects_update_and_upgrades() {
        use std::net::SocketAddr;
        use zenpie_host::discovery::{
            DEFAULT_PACKAGE_CACHE_MAX_BYTES, OFFICIAL_REPOSITORY, OFFICIAL_SOURCE_ID, Source,
            Sources, UpdateStatus,
        };
        use zenpie_host::package;

        use crate::gateway::{GatewayOptions, start};

        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
        dirs.ensure().expect("dirs");

        let pkg_v102 = tmp.path().join("pkg-v102");
        std::fs::create_dir_all(&pkg_v102).expect("mkdir pkg");
        std::fs::write(
            pkg_v102.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "provider-legacy-demo"
name = "Legacy Demo"
version = "1.0.2"
abi_version = "1.0"
decl_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "upgraded 1.0.2"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
            ),
        )
        .expect("write v102");
        let (archive_bytes, archive_sha) = package::pack(&pkg_v102).expect("pack v102");
        zenpie_host::discovery::package_cache_put(
            &dirs.cache,
            &archive_sha,
            &archive_bytes,
            DEFAULT_PACKAGE_CACHE_MAX_BYTES,
        )
        .expect("cache put");

        let index_body = serde_json::json!({
            "schema_version": 1,
            "repository": OFFICIAL_REPOSITORY,
            "revision": 20,
            "updated_at": "2026-12-10T00:00:00Z",
            "plugins": [{
                "id": "provider-legacy-demo",
                "name": "Legacy Demo",
                "description": "upgraded",
                "path": "providers/legacy-demo",
                "version": "1.0.2",
                "tag": "provider-legacy-demo-v1.0.2",
                "abi_version": "1.0",
                "decl_version": "1.0",
                "kind": "declarative",
                "targets": ["*"],
                "slots": [{"slot": "provider", "cardinality": "multi"}],
                "download_url": format!("{OFFICIAL_REPOSITORY}/releases/download/provider-legacy-demo-v1.0.2/provider-legacy-demo-1.0.2.zenpie-plugin"),
                "sha256": archive_sha
            }]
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
            "revision": 20,
            "fetched_at": now,
            "last_seen_ids": []
        });
        zenpie_x::atomic_write(
            &dirs.cache.join("discovery/official.json"),
            &serde_json::to_vec(&cache_json).expect("cache json"),
        )
        .expect("write discovery cache");

        // Install legacy 0.1.0 with ABI 0.1 inside a NON-CANONICAL directory name (`legacy-demo`)
        let non_canonical = dirs.plugins().join("legacy-demo");
        std::fs::create_dir_all(non_canonical.join("data")).expect("mkdir legacy");
        std::fs::write(
            non_canonical.join("plugin.toml"),
            format!(
                r#"
schema_version = 1
id = "provider-legacy-demo"
name = "Legacy Demo"
version = "0.1.0"
abi_version = "0.1"
decl_version = "0.1"
kind = "declarative"
activation = "lazy"
repository = "{OFFICIAL_REPOSITORY}"
description = "legacy 0.1.0"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#
            ),
        )
        .expect("write legacy toml");
        std::fs::write(non_canonical.join("data/keep.json"), r#"{"ok":1}"#).expect("keep data");

        let mut opts = GatewayOptions::local(dirs.clone());
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.ipc = false;
        let gw = start(opts).await.expect("start gateway");

        // 1. ABI 0.1 plugin MUST appear in plugin_infos() as Rejected (never silently dropped)
        let infos = gw.shared.plugin_infos();
        let legacy_info = infos
            .iter()
            .find(|p| p.id == "provider-legacy-demo")
            .expect("ABI 0.1 plugin must be visible in plugin_infos()");
        assert_eq!(legacy_info.version, "0.1.0");
        assert!(matches!(
            legacy_info.state,
            zenpie_api::PluginState::Rejected { .. }
        ));

        // 2. Catalog marks it installed by manifest.id, and updates_local detects 0.1.0 -> 1.0.2
        let cat = gw.shared.catalog_local(None, false).expect("catalog_local");
        assert!(
            cat.plugins
                .iter()
                .any(|p| p.entry.id == "provider-legacy-demo" && p.installed),
            "non-canonical folder plugin must be recognized as installed by manifest.id"
        );
        let updates = gw.shared.updates_local().expect("updates_local");
        assert!(updates.iter().any(|u| matches!(
            u,
            UpdateStatus::UpdateAvailable { id, installed, latest, .. }
            if id == "provider-legacy-demo" && installed == "0.1.0" && latest == "1.0.2"
        )));

        // 3. Preview + apply upgrades cleanly to canonical directory, keeps data/, cleans old folder
        let diff = gw
            .shared
            .preview("provider-legacy-demo", None)
            .await
            .expect("preview upgrade");
        assert_eq!(diff.from_version.as_deref(), Some("0.1.0"));
        assert_eq!(diff.to_version, "1.0.2");
        let applied = gw
            .shared
            .apply_staged("provider-legacy-demo", &diff.new_combined_sha256)
            .await
            .expect("apply upgrade");
        assert_eq!(applied["applied"], true);
        assert!(
            !non_canonical.exists(),
            "old non-canonical directory must be cleaned up after upgrade"
        );
        assert_eq!(
            std::fs::read_to_string(dirs.plugins().join("provider-legacy-demo/data/keep.json"))
                .expect("data kept"),
            r#"{"ok":1}"#
        );
        let after_infos = gw.shared.plugin_infos();
        let upgraded = after_infos
            .iter()
            .find(|p| p.id == "provider-legacy-demo")
            .expect("upgraded info");
        assert_eq!(upgraded.version, "1.0.2");
        assert!(!matches!(
            upgraded.state,
            zenpie_api::PluginState::Rejected { .. }
        ));

        gw.shutdown();
        gw.wait().await;
    }

    #[test]
    fn to_api_discovered_formats_rust_dylib_in_kebab_case() {
        use super::to_api_discovered;
        use zenpie_host::discovery::{self, Discovered};

        let discovered = Discovered {
            source_id: "community".into(),
            entry: discovery::RegistryEntry {
                id: "tool-native".into(),
                name: "Native Tool".into(),
                description: "原生工具插件".into(),
                license: Some("MIT".into()),
                path: "tools/tool-native".into(),
                version: "0.0.1".into(),
                tag: "tool-native-v0.0.1".into(),
                abi_version: "1.0".into(),
                decl_version: None,
                min_host_version: None,
                replaces: Vec::new(),
                kind: zenpie_host::PluginKind::RustDylib,
                targets: Vec::new(),
                slots: vec![discovery::SlotDecl {
                    slot: "tools".into(),
                    cardinality: "multi".into(),
                }],
                download_url:
                    "https://github.com/example/repo/releases/download/v0.0.1/a.zenpie-plugin"
                        .into(),
                sha256: "0".repeat(64),
                published_at: "2026-12-10T00:00:00Z".into(),
                summary: None,
                changelog_url: None,
                deprecated: None,
            },
            installed: false,
            new_in_registry: true,
            incompatible: None,
        };
        let dto = to_api_discovered(discovered);
        assert_eq!(dto.entry.kind, "rust-dylib");
        assert_eq!(dto.entry.slots[0].slot, "tools");
    }
}
