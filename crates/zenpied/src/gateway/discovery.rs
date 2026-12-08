//! 网关侧的插件自发现、安装、更新、回滚与版本锁定（05 规范 §3–§6）。
//!
//! 核心逻辑在 `zenpie_host::discovery`（双宿主共用）；这里只做编排：订阅源持久化、暂存预览、
//! 信任账本与热重载联动、失败自动回滚，以及管理 API / IPC 的入口。
//!
//! 网关只管理网关槽位插件；`skills` / `agent` 插件由桌面端内嵌的 `zenpie-agent` 管理（D5）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_host::discovery::{
    self, Discovered, InstallState, RegistryIndex, Source, Sources, UpdateDiff, UpdateStatus,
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

fn sources_path(s: &Shared) -> std::path::PathBuf {
    s.dirs.data.join("plugin-sources.toml")
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    Manifest::parse(&std::fs::read_to_string(dir.join("plugin.toml")).ok()?).ok()
}

impl Shared {
    /// 订阅源清单。
    pub fn sources(&self) -> Result<Sources, GatewayError> {
        Sources::load(&sources_path(self)).map_err(de)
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
        all.save(&sources_path(self)).map_err(de)?;
        self.emit("plugin.sources_changed", json!({"added": id}));
        Ok(src)
    }

    /// 删除订阅源（已安装插件不受影响，但不再能检查更新）。
    pub fn remove_source(&self, id: &str) -> Result<(), GatewayError> {
        let mut all = self.sources()?;
        let before = all.sources.len();
        all.sources.retain(|s| s.id != id);
        if all.sources.len() == before {
            return Err(GatewayError::NotFound(format!("订阅源 {id}")));
        }
        all.save(&sources_path(self)).map_err(de)?;
        self.emit("plugin.sources_changed", json!({"removed": id}));
        Ok(())
    }

    /// 拉取全部启用源的索引（失败的源记入 `errors`，不影响其他源）。
    async fn indexes(
        &self,
        only: Option<&str>,
    ) -> Result<(BTreeMap<String, RegistryIndex>, Vec<Value>), GatewayError> {
        let mut out = BTreeMap::new();
        let mut errors = Vec::new();
        for src in self.sources()?.sources.into_iter().filter(|s| s.enabled) {
            if only.is_some_and(|o| o != src.id) {
                continue;
            }
            match discovery::fetch_index(&self.http, &src, &self.dirs.cache).await {
                Ok(f) => {
                    errors.push(json!({"source": src.id, "outcome": f.outcome, "fetched_at": f.fetched_at, "revision": f.index.revision}));
                    out.insert(src.id.clone(), f.index);
                }
                Err(e) => errors.push(json!({"source": src.id, "error": e.to_string()})),
            }
        }
        Ok((out, errors))
    }

    fn installed_ids(&self) -> BTreeSet<String> {
        std::fs::read_dir(self.dirs.plugins())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("plugin.toml").is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect()
    }

    /// 自发现（只展示，绝不自动安装）。`mark_seen` 为真时把本次看到的插件记为已读。
    pub async fn discover(
        &self,
        source: Option<&str>,
        mark_seen: bool,
    ) -> Result<Value, GatewayError> {
        let (indexes, sync) = self.indexes(source).await?;
        let installed = self.installed_ids();
        let mut list: Vec<Discovered> = Vec::new();
        for (sid, index) in &indexes {
            let seen = discovery::last_seen(&self.dirs.cache, sid);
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
                discovery::mark_seen(&self.dirs.cache, sid, &ids).map_err(de)?;
            }
        }
        let new = list.iter().filter(|d| d.new_in_registry).count();
        self.emit(
            "plugin.index_refreshed",
            json!({"new": new, "sources": sync}),
        );
        Ok(json!({"plugins": list, "new": new, "sources": sync}))
    }

    /// 已安装插件的更新检查（只认最初安装来源）。
    pub async fn check_updates(&self) -> Result<Vec<UpdateStatus>, GatewayError> {
        let (indexes, _) = self.indexes(None).await?;
        let mut out = Vec::new();
        for id in self.installed_ids() {
            let Some(m) = read_manifest(&self.dirs.plugins().join(&id)) else {
                continue;
            };
            let state = InstallState::load(&self.dirs.data, &id);
            out.push(discovery::check_update(
                &m,
                state.as_ref(),
                &indexes,
                host_version(),
                &self.host_policy,
            ));
        }
        let available = out
            .iter()
            .filter(|u| matches!(u, UpdateStatus::UpdateAvailable { .. }))
            .count();
        self.emit("plugin.updates_checked", json!({"available": available}));
        Ok(out)
    }

    /// 暂存一个索引条目并返回 Diff：`id` 已安装时按其绑定来源更新，否则从 `source`（缺省官方源）首次安装。
    pub async fn preview(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<UpdateDiff, GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let dir = self.dirs.plugins().join(id);
        let current = read_manifest(&dir);
        let state = InstallState::load(&self.dirs.data, id);
        let source_id = match (&current, &state) {
            (Some(_), Some(st)) => st.source_id.clone().ok_or_else(|| {
                GatewayError::Invalid(format!("插件 {id} 是本地安装，不能从索引更新"))
            })?,
            (Some(_), None) => {
                return Err(GatewayError::Invalid(format!(
                    "插件 {id} 没有安装来源记录，不能从索引更新"
                )));
            }
            (None, _) => source.unwrap_or(discovery::OFFICIAL_SOURCE_ID).to_string(),
        };
        if current.is_none() && source.is_some_and(|s| s != source_id) {
            return Err(GatewayError::Invalid("来源不一致".into()));
        }
        let src = self
            .sources()?
            .get(&source_id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("订阅源 {source_id}")))?;
        let fetched = discovery::fetch_index(&self.http, &src, &self.dirs.cache)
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
        let archive = discovery::download(&self.http, &entry.download_url)
            .await
            .map_err(de)?;
        let current_sha = state
            .as_ref()
            .map(|s| s.combined_sha256.clone())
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
        let (tag, download_url, expected_sha) =
            discovery::resolve_standalone_release(&self.http, repo, release_api_url)
                .await
                .map_err(de)?;
        let archive = discovery::download(&self.http, &download_url)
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
            return Err(GatewayError::Invalid(format!(
                "{} 是本机槽位插件，由桌面端 zenpie-agent 安装与管理",
                staged.manifest.id
            )));
        }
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

    /// 彻底卸载插件：停用并从 `active_plugins` 移除、吊销信任账本、清理目录与回滚快照。
    pub async fn remove_plugin(self: &Arc<Self>, id: &str) -> Result<(), GatewayError> {
        discovery::check_plugin_id(id).map_err(de)?;
        let dir = self.dirs.plugins().join(id);
        let rollback = self.dirs.plugins().join(".rollback").join(id);
        let known = dir.exists()
            || rollback.exists()
            || InstallState::load(&self.dirs.data, id).is_some()
            || lock(&self.plugins).contains_key(id);
        if !known {
            return Err(GatewayError::NotFound(format!("插件 {id}")));
        }
        let was_active = self.config().active_plugins.iter().any(|p| p == id);
        if was_active {
            self.mutate_config("plugin.removed", |cfg| {
                cfg.active_plugins.retain(|p| p != id);
                Ok(())
            })?;
        }
        self.loader.deactivate(id).await;
        lock(&self.staged).remove(id);
        lock(&self.ledger).revoke(id);
        self.save_ledger()?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(de)?;
        }
        if rollback.exists() {
            std::fs::remove_dir_all(&rollback).map_err(de)?;
        }
        InstallState::remove(&self.dirs.data, id).map_err(de)?;
        self.refresh_plugins().await?;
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
        let old_trust: Option<TrustRecord> = lock(&self.ledger).get(id).cloned();
        let rollback_root = self.dirs.plugins().join(".rollback").join(id);
        let was_installed = self.dirs.plugins().join(id).join("plugin.toml").is_file();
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

    /// 版本锁定。
    pub fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), GatewayError> {
        let mut st = InstallState::load(&self.dirs.data, id)
            .ok_or_else(|| GatewayError::NotFound(format!("插件 {id} 的安装记录")))?;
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
struct DiscoverReq {
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    mark_seen: bool,
}

async fn discover_route(State(s): State<Arc<Shared>>, body: Option<Json<DiscoverReq>>) -> R<Value> {
    let r = body.map(|b| b.0).unwrap_or_default();
    Ok(Json(s.discover(r.source.as_deref(), r.mark_seen).await?))
}

async fn check_updates_route(State(s): State<Arc<Shared>>) -> R<Vec<UpdateStatus>> {
    Ok(Json(s.check_updates().await?))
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
