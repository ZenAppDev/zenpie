//! 桌面端「插件中心」双宿主控制器（05-plugin-discovery-update.md §6.3 / §7、02-layout.md §4.3）。
//!
//! 协同本机网关（`zenpied` via `AdminClient`）与桌面端内嵌本机宿主（`zenpie-agent::LocalHost`）：
//! - 统一汇总新插件自发现（`NewInRegistry`，只展示不自动安装）与双宿主已装插件更新数；
//! - 生成系统级不可伪造的原生更新/安装确认模型（双 SHA-256 + 逐项权限 Diff + 琥珀色高危提示）；
//! - 批量更新严格只放行「无权限扩张且未升格 `rust-dylib`」的补丁，高危项强制留待逐个独立确认；
//! - 支持双宿主不断流热更新、保留 `data/` 与一键回退至本地上一版本快照。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::Value;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    ApplyUpdateResult, PluginState, PluginSyncRequest, PluginUpdateStatus, SourceInfo,
};

mod types;
pub use types::*;

/// 双宿主插件中心控制器。
#[derive(Debug, Clone)]
pub struct PluginCenter {
    admin: AdminClient,
    agent: Option<Arc<LocalHost>>,
    data_dir: PathBuf,
    cache_dir: PathBuf,
}

impl PluginCenter {
    /// 构造控制器（`data_dir` 与 `cache_dir` 来自 `DaemonCtl::dirs()`）。
    pub fn new(
        admin: AdminClient,
        agent: Option<Arc<LocalHost>>,
        data_dir: PathBuf,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            admin,
            agent,
            data_dir,
            cache_dir,
        }
    }

    fn has_rollback(data_dir: &Path, id: &str) -> bool {
        let root = data_dir.join("plugins").join(".rollback").join(id);
        std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().is_dir() && e.path().join("plugin.toml").is_file())
    }

    fn is_pinned(data_dir: &Path, id: &str, update: Option<&PluginUpdateStatus>) -> bool {
        if matches!(update, Some(PluginUpdateStatus::Pinned { .. })) {
            return true;
        }
        let path = data_dir.join("plugin-state").join(format!("{id}.json"));
        std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("pinned").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    /// 纯本地秒读双宿主已安装插件、独占槽位与基于本地共享缓存的更新比对（**严禁发起任何外网请求**，11 规范 §4.1 / §4.3）。
    pub async fn local_snapshot(&self) -> Result<LocalPluginsSnapshot, PluginCenterError> {
        let gw_plugins = self
            .admin
            .plugins()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;

        // 双宿主更新比对一律读取本地共享缓存（零外网请求）
        let mut updates: BTreeMap<String, PluginUpdateStatus> = BTreeMap::new();
        for st in self
            .admin
            .plugin_updates()
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?
        {
            updates.insert(st.id().to_string(), st);
        }
        if let Some(agent) = &self.agent {
            let raw = agent
                .check_updates_from_cache_json(&self.cache_dir)
                .map_err(|e| PluginCenterError::Local(e.to_string()))?;
            let local_updates: Vec<PluginUpdateStatus> = serde_json::from_value(raw)
                .map_err(|e| PluginCenterError::Decode(e.to_string()))?;
            for st in local_updates {
                updates.insert(st.id().to_string(), st);
            }
        }

        let mut installed = Vec::new();
        for p in gw_plugins {
            let slots: Vec<String> = p.slots.iter().map(|s| s.slot.clone()).collect();
            let active = matches!(p.state, PluginState::Active { .. });
            let state_label = match &p.state {
                PluginState::Active { .. } => "已激活".into(),
                PluginState::Inactive => "未启用".into(),
                PluginState::PendingConfirmation { .. } => "待确认".into(),
                PluginState::Rejected { .. } => "已拒绝".into(),
                PluginState::Quarantined => "已隔离".into(),
                PluginState::Failed { .. } => "加载失败".into(),
                _ => "未知".into(),
            };
            let pending_reasons = match &p.state {
                PluginState::PendingConfirmation { reasons } => reasons.clone(),
                _ => Vec::new(),
            };
            let update = updates.get(&p.id).cloned();
            let can_rollback = Self::has_rollback(&self.data_dir, &p.id);
            let pinned = Self::is_pinned(&self.data_dir, &p.id, update.as_ref());
            installed.push(InstalledPluginRow {
                id: p.id,
                name: p.name,
                version: p.version,
                kind: p.kind,
                slots,
                host: PluginHost::Gateway,
                source: p.source,
                enabled: p.enabled,
                active,
                state_label,
                sha256: p.sha256,
                update,
                can_rollback,
                pinned,
                pending_reasons,
                capabilities: p.capabilities,
            });
        }

        if let Some(agent) = &self.agent {
            for p in agent.plugins() {
                let active = p.state == LocalState::Active;
                let state_label = match &p.state {
                    LocalState::Active => "已激活".into(),
                    LocalState::Inactive => "未启用".into(),
                    LocalState::PendingConfirmation { .. } => "待确认".into(),
                    LocalState::Rejected { .. } => "已拒绝".into(),
                    LocalState::Failed { .. } => "加载失败".into(),
                    _ => "未知".into(),
                };
                let pending_reasons = match &p.state {
                    LocalState::PendingConfirmation { reasons } => reasons.clone(),
                    _ => Vec::new(),
                };
                let update = updates.get(&p.id).cloned();
                let pinned = Self::is_pinned(&self.data_dir, &p.id, update.as_ref());
                installed.push(InstalledPluginRow {
                    id: p.id,
                    name: p.name,
                    version: p.version,
                    kind: p.kind,
                    slots: p.slots,
                    host: PluginHost::Local,
                    source: p.source,
                    enabled: p.enabled,
                    active,
                    state_label,
                    sha256: p.sha256,
                    update,
                    can_rollback: p.can_rollback,
                    pinned,
                    pending_reasons,
                    capabilities: p.capabilities,
                });
            }
        }
        installed.sort_by(|a, b| a.id.cmp(&b.id));

        let exclusive_slots: Vec<ExclusiveSlotRow> = EXCLUSIVE_SLOTS
            .iter()
            .map(|slot| {
                let host = if *slot == "skills" {
                    PluginHost::Local
                } else {
                    PluginHost::Gateway
                };
                let candidates: Vec<String> = installed
                    .iter()
                    .filter(|p| p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone())
                    .collect();
                let active_id = installed
                    .iter()
                    .find(|p| p.active && p.slots.iter().any(|s| s == slot))
                    .map(|p| p.id.clone());
                ExclusiveSlotRow {
                    slot: (*slot).to_string(),
                    host,
                    active_id,
                    candidates,
                }
            })
            .collect();

        let update_count = installed
            .iter()
            .filter(|p| matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. })))
            .count();

        Ok(LocalPluginsSnapshot {
            installed,
            exclusive_slots,
            update_count,
        })
    }

    /// 纯本地秒读远端仓库目录缓存（**严禁发起任何外网请求**，11 规范 §4.1 / §4.3）。
    pub async fn cached_catalog(
        &self,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let resp = self
            .admin
            .plugin_catalog(None, mark_seen)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        let catalog: Vec<CatalogPluginRow> = resp
            .plugins
            .into_iter()
            .map(|d| {
                let slot_names: Vec<String> =
                    d.entry.slots.iter().map(|s| s.slot.clone()).collect();
                let host = PluginHost::for_slots(&slot_names);
                CatalogPluginRow {
                    source_id: d.source_id,
                    entry: d.entry,
                    host,
                    installed: d.installed,
                    new_in_registry: d.new_in_registry,
                    incompatible: d.incompatible,
                }
            })
            .collect();
        let new_count = catalog.iter().filter(|c| c.new_in_registry).count();
        Ok(RemoteCatalogSnapshot {
            catalog,
            new_count,
            last_synced_at: resp.last_synced_at,
            stale: resp.stale,
            sources: resp.sources,
        })
    }

    /// 显式异步同步远端仓库索引（Fresh TTL + Single-Flight + ETag；由 `zenpied` 统一主写共享缓存，双宿主共用）。
    pub async fn sync_catalog(
        &self,
        source: Option<&str>,
        force: bool,
        mark_seen: bool,
    ) -> Result<RemoteCatalogSnapshot, PluginCenterError> {
        let req = PluginSyncRequest {
            source: source.map(str::to_string),
            force,
            mark_seen: false,
        };
        self.admin
            .sync_plugins(&req)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        self.cached_catalog(mark_seen).await
    }

    /// 刷新双宿主已装插件、索引自发现目录与更新状态（兼容既有调用方；仅发起 1 次共享索引条件刷新，再由双宿主纯本地比对）。
    pub async fn snapshot(
        &self,
        mark_seen: bool,
    ) -> Result<PluginCenterSnapshot, PluginCenterError> {
        let remote = self.sync_catalog(None, true, mark_seen).await?;
        let local = self.local_snapshot().await?;
        Ok(PluginCenterSnapshot {
            installed: local.installed,
            catalog: remote.catalog,
            exclusive_slots: local.exclusive_slots,
            update_count: local.update_count,
            new_count: remote.new_count,
        })
    }

    /// 按归属宿主暂存一个新插件安装并返回原生确认框模型（Stage 0，零代码执行）。
    pub async fn preview_install(
        &self,
        id: &str,
        source: Option<&str>,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = match host {
            PluginHost::Gateway => self
                .admin
                .install_preview(id, source)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string()))?,
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let raw = agent
                    .preview_update_json(&self.cache_dir, id, source)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                serde_json::from_value(raw).map_err(|e| PluginCenterError::Decode(e.to_string()))?
            }
        };
        Ok(ApprovalDialogModel::from_diff(diff, host))
    }

    /// 按归属宿主暂存一个已装插件的更新并返回原生确认框模型（Stage 0，零代码执行）。
    pub async fn preview_update(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = match host {
            PluginHost::Gateway => self
                .admin
                .update_preview(id)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string()))?,
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let raw = agent
                    .preview_update_json(&self.cache_dir, id, None)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                serde_json::from_value(raw).map_err(|e| PluginCenterError::Decode(e.to_string()))?
            }
        };
        Ok(ApprovalDialogModel::from_diff(diff, host))
    }

    /// 用户在原生确认框点击「确认并更新」后，校验摘要一致性并在对应宿主落盘热重载。
    pub async fn confirm_and_apply(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        self.confirm_and_apply_with_enable(dialog, confirmed_sha256, None)
            .await
    }

    /// 校验摘要并在对应宿主应用暂存包；`auto_enable = Some(false)` 时首次安装不激活也不热加载插件。
    pub async fn confirm_and_apply_with_enable(
        &self,
        dialog: &ApprovalDialogModel,
        confirmed_sha256: &str,
        auto_enable: Option<bool>,
    ) -> Result<ApplyUpdateResult, PluginCenterError> {
        if confirmed_sha256 != dialog.new_combined_sha256 {
            return Err(PluginCenterError::ConfirmMismatch);
        }
        match dialog.host {
            PluginHost::Gateway => self
                .admin
                .update_apply_with_options(&dialog.plugin_id, confirmed_sha256, auto_enable)
                .await
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let out = agent
                    .apply_staged(&dialog.plugin_id, confirmed_sha256)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
                Ok(ApplyUpdateResult {
                    applied: out.applied,
                    id: Some(out.id),
                    version: Some(out.version),
                    rolled_back: out.rolled_back,
                    reason: out.reason,
                })
            }
        }
    }

    /// 批量更新双宿主中「无权限扩张且未升格 `rust-dylib`」的补丁更新；
    /// 任何权限扩张或形态升格一律拦截并放进 `needs_individual_review`，交由独立弹窗逐个确认（05 规范 §5.1）。
    pub async fn batch_update_unchanged(&self) -> Result<BatchUpdateOutcome, PluginCenterError> {
        let snap = self.snapshot(false).await?;
        let mut applied = Vec::new();
        let mut needs_individual_review = Vec::new();
        for row in snap.installed {
            if !matches!(row.update, Some(PluginUpdateStatus::UpdateAvailable { .. })) {
                continue;
            }
            let dialog = self.preview_update(&row.id, row.host).await?;
            if dialog.high_risk_amber {
                needs_individual_review.push(dialog);
            } else {
                let sha = dialog.new_combined_sha256.clone();
                applied.push(self.confirm_and_apply(&dialog, &sha).await?);
            }
        }
        Ok(BatchUpdateOutcome {
            applied,
            needs_individual_review,
        })
    }

    /// 启用或停用指定插件（双宿主统一分发）。
    pub async fn set_enabled(
        &self,
        id: &str,
        host: PluginHost,
        enabled: bool,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => if enabled {
                self.admin.enable(id).await
            } else {
                self.admin.disable(id).await
            }
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_enabled(id, enabled)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 原子切换独占能力槽位激活项（网关 `router`/`protocol`/`mcp` 与本机 `skills` 双宿主通用）。
    pub async fn switch_exclusive(
        &self,
        id: &str,
        slot: &str,
        host: PluginHost,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .activate_exclusive(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .switch_exclusive(slot, id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 确认待确认态（`PendingConfirmation`）插件的联合 SHA-256 摘要（双宿主通用）。
    pub async fn confirm_plugin(
        &self,
        id: &str,
        host: PluginHost,
        expected_sha256: &str,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .confirm(id, expected_sha256)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .confirm(id, expected_sha256)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 彻底卸载插件（双宿主统一分发：网关走 `DELETE /api/v1/plugins/{id}`，本机走 `LocalHost::remove_plugin`）。
    pub async fn remove_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .remove_plugin(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .remove_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 列出全部插件索引订阅源。
    pub async fn sources(&self) -> Result<Vec<SourceInfo>, PluginCenterError> {
        self.admin
            .sources()
            .await
            .map(|s| s.sources)
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 添加插件索引订阅源。
    pub async fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<SourceInfo, PluginCenterError> {
        self.admin
            .add_source(id, repository, index_url)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 删除插件索引订阅源（已安装插件不受影响）。
    pub async fn remove_source(&self, id: &str) -> Result<(), PluginCenterError> {
        self.admin
            .remove_source(id)
            .await
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 从无 `registry.json` 的社区单插件 GitHub 仓库暂存预览安装（Stage 0）。
    pub async fn preview_install_repo(
        &self,
        repository: &str,
    ) -> Result<ApprovalDialogModel, PluginCenterError> {
        let diff = self
            .admin
            .install_repo_preview(repository, None)
            .await
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
        Ok(ApprovalDialogModel::from_diff(diff, PluginHost::Gateway))
    }

    /// 锁定或解除插件版本锁定（双宿主通用）。
    pub async fn set_pinned(
        &self,
        id: &str,
        host: PluginHost,
        pinned: bool,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => if pinned {
                self.admin.pin_plugin(id).await
            } else {
                self.admin.unpin_plugin(id).await
            }
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_pinned(id, pinned)
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 热重载插件（网关经 `/api/v1/plugins/{id}/reload`，本机经 `LocalHost::reload_plugin`）。
    pub async fn reload_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .reload_plugin(id)
                .await
                .map(|_| ())
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .reload_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }

    /// 读取单个插件的运行期授权主机与模块设置（双宿主通用）。
    pub async fn load_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        match host {
            PluginHost::Gateway => {
                let granted_hosts = self
                    .admin
                    .granted_hosts(id)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                let settings = self
                    .admin
                    .settings(id, module)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                Ok(PluginDetailSnapshot {
                    id: id.to_string(),
                    host,
                    module: module.to_string(),
                    granted_hosts,
                    settings,
                })
            }
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                let settings = agent.settings(id, module);
                Ok(PluginDetailSnapshot {
                    id: id.to_string(),
                    host,
                    module: module.to_string(),
                    granted_hosts: Vec::new(),
                    settings,
                })
            }
        }
    }

    /// 保存单个插件的运行期授权主机与模块设置（双宿主通用）。
    pub async fn save_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
        granted_hosts: Option<&[String]>,
        settings: &Value,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        if !settings.is_object() {
            return Err(PluginCenterError::Decode(
                "模块设置必须是合法的 JSON 对象".into(),
            ));
        }
        match host {
            PluginHost::Gateway => {
                if let Some(hosts) = granted_hosts {
                    self.admin
                        .put_granted_hosts(id, hosts)
                        .await
                        .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                }
                self.admin
                    .put_settings(id, module, settings)
                    .await
                    .map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
            }
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .set_settings(id, module, settings.clone())
                    .map_err(|e| PluginCenterError::Local(e.to_string()))?;
            }
        }
        self.load_plugin_detail(id, host, module).await
    }

    /// 一键回退至本地上一版本快照（双宿主通用，无需联网）。
    pub async fn rollback(&self, id: &str, host: PluginHost) -> Result<String, PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .rollback_plugin(id)
                .await
                .map(|r| r.version)
                .map_err(|e| PluginCenterError::Gateway(e.to_string())),
            PluginHost::Local => {
                let agent = self
                    .agent
                    .as_ref()
                    .ok_or(PluginCenterError::LocalUnavailable)?;
                agent
                    .rollback_plugin(id)
                    .await
                    .map_err(|e| PluginCenterError::Local(e.to_string()))
            }
        }
    }
}
