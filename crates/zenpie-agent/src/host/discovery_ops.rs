//! 本机插件更新检查、索引/单仓库暂存预览、应用与自动回滚、卸载及版本锁定。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use zenpie_host::discovery::{self, DEFAULT_FRESH_TTL_SECS, InstallState, Sources};
use zenpie_host::{Candidate, Manifest, TrustRecord, Version, digest_dir};

use super::{
    ACTIVE_FILE, HostError, LEDGER_FILE, LocalApplyOutcome, LocalHost, LocalState, host_version,
    io, lock, read_manifest,
};

fn clear_readonly_flag(path: &Path, meta: &std::fs::Metadata) {
    let mut perms = meta.permissions();
    if !perms.readonly() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() | 0o200);
    }
    #[cfg(windows)]
    {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "Windows-only FILE_ATTRIBUTE_READONLY clear; Unix uses PermissionsExt 0o200"
        )]
        perms.set_readonly(false);
    }
    let _ = std::fs::set_permissions(path, perms);
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    clear_readonly_flag(path, &meta);
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

/// 跨平台清理目录：删除前清除只读属性，Windows 遇到短暂文件占用时按指数退避重试。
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

impl LocalHost {
    /// 纯本地只读检查本机插件更新：直接读取与网关共享的 `cache/discovery/<src>.json`，**零外网请求**（11 规范 §4.3）。
    pub fn check_updates_from_cache_json(&self, cache_dir: &Path) -> Result<Value, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let now = zenpie_x::now_unix_secs();
        let mut indexes = BTreeMap::new();
        let mut enabled_sources = BTreeSet::new();
        for src in sources.sources.into_iter().filter(|s| s.enabled) {
            enabled_sources.insert(src.id.clone());
            if let Some(cached) =
                discovery::read_cached_index(&src, cache_dir, now, DEFAULT_FRESH_TTL_SECS)
            {
                indexes.insert(src.id.clone(), cached.index);
            }
        }
        let mut out = Vec::new();
        let manifests: Vec<Manifest> = lock(&self.records)
            .values()
            .filter_map(|r| {
                r.candidate
                    .as_ref()
                    .map(|c| c.manifest.clone())
                    .or_else(|| r.rejected_manifest.clone())
            })
            .collect();
        for m in manifests {
            let state = InstallState::load(&self.data_dir, &m.id);
            out.push(discovery::check_update_with_enabled_sources(
                &m,
                state.as_ref(),
                &indexes,
                &enabled_sources,
                host_version(),
                &self.host_policy,
            ));
        }
        serde_json::to_value(out).map_err(io)
    }

    /// 纯本地只读计算已安装插件的诊断与迁移提示（零外网请求）：
    /// - `switchable_source_id`：`LocalOnly` 插件若声明仓库严格匹配已启用订阅源且包含该 id，返回可切换源 id；
    /// - `replacement_*`：旧插件已更名或被取代（如 `protocol-hub` -> `protocol-bridge`）时返回替代插件元数据。
    pub fn plugin_update_diagnostics_json(&self, cache_dir: &Path, ids: &[String]) -> Value {
        let Ok(sources) = Sources::load(&self.dirs.plugin_sources_path()) else {
            return Value::Object(serde_json::Map::new());
        };
        let now = zenpie_x::now_unix_secs();
        let mut indexes = BTreeMap::new();
        for src in sources.sources.iter().filter(|s| s.enabled) {
            if let Some(cached) =
                discovery::read_cached_index(src, cache_dir, now, DEFAULT_FRESH_TTL_SECS)
            {
                indexes.insert(src.id.clone(), cached.index);
            }
        }
        let installed = discovery::find_installed_plugins(&self.plugins_dir());
        let mut out = serde_json::Map::new();
        for id in ids {
            let switchable_source_id = installed.get(id).and_then(|(_, manifest)| {
                let state = InstallState::load(&self.data_dir, id);
                discovery::matching_registry_source_for_local(
                    manifest,
                    state.as_ref(),
                    &sources,
                    &indexes,
                )
                .map(|s| s.id.clone())
            });
            let replacement = discovery::find_replacement_entry(id, &indexes);
            if switchable_source_id.is_none() && replacement.is_none() {
                continue;
            }
            let (replacement_id, replacement_name, replacement_source_id, replacement_is_local) =
                match replacement {
                    Some((src_id, entry)) => (
                        Some(entry.id.clone()),
                        Some(entry.name.clone()),
                        Some(src_id.to_string()),
                        entry
                            .slots
                            .iter()
                            .any(|s| s.slot == "skills" || s.slot == "agent"),
                    ),
                    None => (None, None, None, false),
                };
            out.insert(
                id.clone(),
                json!({
                    "switchable_source_id": switchable_source_id,
                    "replacement_id": replacement_id,
                    "replacement_name": replacement_name,
                    "replacement_source_id": replacement_source_id,
                    "replacement_is_local": replacement_is_local,
                }),
            );
        }
        Value::Object(out)
    }

    /// 显式把本地安装插件（`dev_dir` / `local_archive` / 历史无记录）切换回同仓库的已启用订阅源
    /// （严格校验规范化 `repository` 一致，符合 ADR-0013，绝不跨仓库劫持），返回绑定的订阅源 id。
    pub fn rebind_plugin_to_registry_source(&self, id: &str) -> Result<String, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let st = discovery::rebind_installed_to_registry(
            &self.plugins_dir(),
            &self.data_dir,
            id,
            &sources,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        Ok(st
            .source_id
            .unwrap_or_else(|| discovery::OFFICIAL_SOURCE_ID.to_string()))
    }

    /// 按订阅源清单检查全部已安装本机插件的更新状态（JSON 格式与 `zenpie-api::PluginUpdateStatus` 一致）。
    pub async fn check_updates_json(&self, cache_dir: &Path) -> Result<Value, HostError> {
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let http = self.http_client();
        let mut indexes = BTreeMap::new();
        let mut enabled_sources = BTreeSet::new();
        for src in sources.sources.into_iter().filter(|s| s.enabled) {
            enabled_sources.insert(src.id.clone());
            if let Ok(fetched) = discovery::fetch_index(&http, &src, cache_dir).await {
                indexes.insert(src.id.clone(), fetched.index);
            }
        }
        let mut out = Vec::new();
        let manifests: Vec<Manifest> = lock(&self.records)
            .values()
            .filter_map(|r| {
                r.candidate
                    .as_ref()
                    .map(|c| c.manifest.clone())
                    .or_else(|| r.rejected_manifest.clone())
            })
            .collect();
        for m in manifests {
            let state = InstallState::load(&self.data_dir, &m.id);
            out.push(discovery::check_update_with_enabled_sources(
                &m,
                state.as_ref(),
                &indexes,
                &enabled_sources,
                host_version(),
                &self.host_policy,
            ));
        }
        serde_json::to_value(out).map_err(io)
    }

    /// 暂存本机槽位插件（`skills` / `agent`）的安装或更新并返回 Stage 0 `UpdateDiff` JSON。
    pub async fn preview_update_json(
        &self,
        cache_dir: &Path,
        id: &str,
        source: Option<&str>,
    ) -> Result<Value, HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (dir, current) = match discovery::find_installed_plugin_dir(&self.plugins_dir(), id) {
            Some((d, m)) => (d, Some(m)),
            None => (self.plugins_dir().join(id), None),
        };
        let state = InstallState::load(&self.data_dir, id);
        let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
        let source_id = match &current {
            Some(manifest) => {
                discovery::resolve_installed_source_id(manifest, state.as_ref(), &sources)
                    .map_err(|e| HostError::InvalidPlan(e.to_string()))?
            }
            None => source.unwrap_or(discovery::OFFICIAL_SOURCE_ID).to_string(),
        };
        if source.is_some_and(|s| s != source_id) {
            return Err(HostError::InvalidPlan("来源不一致".into()));
        }
        let src = sources
            .get(&source_id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("订阅源 {source_id}")))?;
        let http = self.http_client();
        let fetched = discovery::fetch_index(&http, &src, cache_dir)
            .await
            .map_err(io)?;
        let entry = fetched
            .index
            .get(id)
            .cloned()
            .ok_or_else(|| HostError::NotFound(format!("索引 {source_id} 中的插件 {id}")))?;
        discovery::compatibility(&entry, host_version(), &self.host_policy)
            .map_err(HostError::InvalidPlan)?;
        if !entry
            .slots
            .iter()
            .any(|s| s.slot == "skills" || s.slot == "agent")
        {
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由 zenpied 安装与管理"
            )));
        }
        discovery::validate_download_url(&src.repository, &entry.tag, &entry.download_url)
            .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (archive, _) =
            discovery::download_cached(&http, &entry.download_url, &entry.sha256, cache_dir)
                .await
                .map_err(io)?;
        let current_sha = current
            .as_ref()
            .and_then(|m| {
                state
                    .as_ref()
                    .map(|s| s.combined_sha256.clone())
                    .or_else(|| digest_dir(&dir, m).ok())
            })
            .unwrap_or_default();
        let staged = discovery::stage_archive(
            &archive,
            &entry,
            &src,
            &self.plugins_dir(),
            current.as_ref().map(|m| (m, current_sha.as_str())),
            &self.host_policy,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let diff_json = serde_json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id.to_string(), staged);
        Ok(diff_json)
    }

    /// 从社区单插件仓库地址直接暂存本机槽位插件（`skills` / `agent`）并返回 Stage 0 `UpdateDiff` JSON。
    ///
    /// - 生产环境要求 `https://` 仓库地址；开启 `http_policy.allow_plain_http` 或显式指定 `release_api_url`（测试场景）时兼容 `http://`；
    /// - 若同 `id` 插件已安装，由 [`discovery::stage_standalone_archive`] 校验来源仓库绑定并计算 Stage 0 权限增量 Diff；
    /// - 自动拒绝网关槽位插件与超过当前宿主版本的 `min_host_version`，并清理临时暂存目录。
    pub async fn preview_repo_json(
        &self,
        cache_dir: &Path,
        repository: &str,
        release_api_url: Option<&str>,
    ) -> Result<Value, HostError> {
        let repo = repository.trim().trim_end_matches('/');
        let https = repo.starts_with("https://");
        let allow_http = self.http_policy.allow_plain_http || release_api_url.is_some();
        if !(https || (allow_http && repo.starts_with("http://"))) {
            return Err(HostError::InvalidPlan(format!(
                "仓库地址 {repo} 必须是 https 地址"
            )));
        }
        let http = self.http_client();
        let (tag, download_url, expected_sha) =
            discovery::resolve_standalone_release(&http, repo, release_api_url)
                .await
                .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let (archive, _) =
            discovery::download_cached(&http, &download_url, &expected_sha, cache_dir)
                .await
                .map_err(io)?;
        let staged = discovery::stage_standalone_archive(
            &archive,
            repo,
            &tag,
            &expected_sha,
            &self.plugins_dir(),
            None,
            &self.host_policy,
        )
        .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        if let Some(min_raw) = &staged.manifest.min_host_version {
            let min_ver = min_raw.parse::<Version>().map_err(|_| {
                let _ = remove_dir_all_resilient(&staged.dir);
                HostError::InvalidPlan(format!("清单 min_host_version `{min_raw}` 不是合法 SemVer"))
            })?;
            let cur = host_version();
            if min_ver > cur {
                let _ = remove_dir_all_resilient(&staged.dir);
                return Err(HostError::InvalidPlan(format!(
                    "插件要求宿主版本 >= {min_ver}（当前 {cur}）"
                )));
            }
        }
        if staged
            .manifest
            .modules
            .iter()
            .any(|m| m.slot.runs_in_gateway())
        {
            let id = staged.manifest.id.clone();
            let _ = remove_dir_all_resilient(&staged.dir);
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由网关安装与管理"
            )));
        }
        let _ = discovery::save_staged_meta(&self.dirs.state, &staged);
        let id = staged.manifest.id.clone();
        let diff_json = serde_json::to_value(&staged.diff).map_err(io)?;
        lock(&self.staged).insert(id, staged);
        Ok(diff_json)
    }

    /// 携带用户确认的联合 SHA-256 落盘更新本机插件、更新账本并触发 Stage 6 热重载；
    /// 停用态保持停用，激活态新版实例化失败自动回滚。
    pub async fn apply_staged(
        &self,
        id: &str,
        confirmed_sha256: &str,
    ) -> Result<LocalApplyOutcome, HostError> {
        let staged = lock(&self.staged)
            .remove(id)
            .ok_or_else(|| HostError::InvalidPlan(format!("没有 {id} 的暂存预览，请先查看更新")))?;
        discovery::remove_staged_meta(&self.dirs.state, id);
        let old_trust: Option<TrustRecord> = lock(&self.ledger).get(id).cloned();
        let rollback_root = self.plugins_dir().join(".rollback").join(id);
        let was_installed = discovery::find_installed_plugin_dir(&self.plugins_dir(), id).is_some();

        discovery::apply(
            &self.plugins_dir(),
            &self.data_dir,
            &staged,
            confirmed_sha256,
        )
        .map_err(|e| match e {
            discovery::DiscoveryError::ConfirmMismatch { .. } => HostError::ConfirmMismatch,
            other => io(other),
        })?;

        if let Some(t) = &old_trust
            && was_installed
        {
            let bytes = serde_json::to_vec(t).map_err(io)?;
            zenpie_x::atomic_write(&rollback_root.join("trust.json"), &bytes).map_err(io)?;
        }

        let ledger_text = {
            let candidate = Candidate {
                manifest: staged.manifest.clone(),
                sha256: staged.state.combined_sha256.clone(),
                source: staged.state.source_label(),
            };
            let mut ledger = lock(&self.ledger);
            ledger.confirm(&candidate);
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), ledger_text.as_bytes())
            .map_err(io)?;

        self.refresh().await?;
        let state = lock(&self.records).get(id).map(|r| r.state.clone());
        if let Some(LocalState::Failed { reason }) = state
            && was_installed
        {
            let rolled = self.rollback_plugin(id).await?;
            return Ok(LocalApplyOutcome {
                applied: false,
                id: id.to_string(),
                version: staged.manifest.version,
                rolled_back: Some(rolled),
                reason: Some(reason),
            });
        }
        Ok(LocalApplyOutcome {
            applied: true,
            id: id.to_string(),
            version: staged.manifest.version,
            rolled_back: None,
            reason: None,
        })
    }

    /// 回退本机插件到最近一份本地快照并恢复旧信任记录，无需联网。
    pub async fn rollback_plugin(&self, id: &str) -> Result<String, HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let root = self.plugins_dir().join(".rollback").join(id);
        let trust: Option<TrustRecord> = std::fs::read(root.join("trust.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let (version, _) =
            discovery::rollback(&self.plugins_dir(), &self.data_dir, id).map_err(io)?;
        let ledger_text = {
            let mut ledger = lock(&self.ledger);
            match trust {
                Some(t) => ledger.restore(t),
                None => {
                    ledger.revoke(id);
                }
            }
            ledger.to_toml().map_err(io)?
        };
        zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), ledger_text.as_bytes())
            .map_err(io)?;
        self.refresh().await?;
        Ok(version)
    }

    /// 彻底卸载本机槽位插件（`skills` / `agent`）：拒绝网关槽位插件、停用并从 `agent-active.json` 移除、
    /// 吊销本机信任账本、清理插件目录 / 回滚快照 / 暂存目录与安装来源记录，同时保留受管技能库与 Agent 备份快照。
    pub async fn remove_plugin(&self, id: &str) -> Result<(), HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let plugins_dir = self.plugins_dir();
        let dir = plugins_dir.join(id);
        let rollback = plugins_dir.join(".rollback").join(id);
        let record_dir = lock(&self.records).get(id).map(|r| r.dir.clone());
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
            && !m.modules.iter().any(|md| !md.slot.runs_in_gateway())
        {
            return Err(HostError::InvalidPlan(format!(
                "{id} 是网关槽位插件，应由 zenpied 卸载与管理"
            )));
        }
        let known = dir.exists()
            || record_dir.as_ref().is_some_and(|d| d.exists())
            || rollback.exists()
            || InstallState::load(&self.data_dir, id).is_some()
            || lock(&self.records).contains_key(id)
            || lock(&self.staged).contains_key(id);
        if !known {
            return Err(HostError::NotFound(id.to_string()));
        }

        let active_bytes = {
            let mut active = lock(&self.active);
            if active.remove(id) {
                Some(serde_json::to_vec_pretty(&*active).map_err(io)?)
            } else {
                None
            }
        };
        if let Some(bytes) = active_bytes {
            zenpie_x::atomic_write_restricted(&self.data_dir.join(ACTIVE_FILE), &bytes)
                .map_err(io)?;
        }

        self.loader.deactivate(id).await;
        if let Some(staged) = lock(&self.staged).remove(id)
            && staged.dir.exists()
        {
            let _ = remove_dir_all_resilient(&staged.dir);
        }
        discovery::remove_staged_meta(&self.dirs.state, id);
        cleanup_staging_dirs(&plugins_dir, id);

        let ledger_text = {
            let mut ledger = lock(&self.ledger);
            if ledger.revoke(id).is_some() {
                Some(ledger.to_toml().map_err(io)?)
            } else {
                None
            }
        };
        if let Some(text) = ledger_text {
            zenpie_x::atomic_write_restricted(&self.data_dir.join(LEDGER_FILE), text.as_bytes())
                .map_err(io)?;
        }

        remove_dir_all_resilient(&dir).map_err(io)?;
        if let Some(rec_dir) = record_dir
            && rec_dir != dir
            && rec_dir.parent() == Some(plugins_dir.as_path())
        {
            remove_dir_all_resilient(&rec_dir).map_err(io)?;
        }
        remove_dir_all_resilient(&rollback).map_err(io)?;
        InstallState::remove(&self.data_dir, id).map_err(io)?;
        self.refresh().await?;
        Ok(())
    }

    /// 锁定或解除本机插件版本锁定（缺少安装记录的同源旧插件会按 ADR-0013 严格仓库匹配补建安装记录）。
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), HostError> {
        discovery::check_plugin_id(id).map_err(|e| HostError::InvalidPlan(e.to_string()))?;
        let mut st = match InstallState::load(&self.data_dir, id) {
            Some(st) => st,
            None => {
                let (dir, manifest) = discovery::find_installed_plugin_dir(&self.plugins_dir(), id)
                    .ok_or_else(|| HostError::NotFound(format!("插件 {id} 的安装记录")))?;
                let sources = Sources::load(&self.dirs.plugin_sources_path()).map_err(io)?;
                let source_id = discovery::resolve_installed_source_id(&manifest, None, &sources)
                    .map_err(|e| HostError::InvalidPlan(e.to_string()))?;
                let src = sources
                    .get(&source_id)
                    .ok_or_else(|| HostError::NotFound(format!("订阅源 {source_id}")))?;
                let combined_sha256 = digest_dir(&dir, &manifest).unwrap_or_default();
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
        st.save(&self.data_dir, id).map_err(io)
    }
}
