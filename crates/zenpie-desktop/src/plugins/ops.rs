//! 双宿主插件生命周期与配置详情读写操作（启停、核心组件切换、权限确认、卸载、来源管理、版本锁定、重新加载、配置读写与一键回退）。

use serde_json::Value;
use zenpie_api::SourceInfo;

use super::{PluginCenter, PluginCenterError, PluginDetailSnapshot, PluginHost};

impl PluginCenter {
    /// 显式将本地安装插件切换回同仓库的已启用插件来源（遵循 ADR-0013 同仓校验）。
    pub fn switch_plugin_to_registry_source(&self, id: &str) -> Result<String, PluginCenterError> {
        let agent = self
            .agent
            .as_ref()
            .ok_or(PluginCenterError::LocalUnavailable)?;
        agent
            .rebind_plugin_to_registry_source(id)
            .map_err(|e| PluginCenterError::Local(e.to_string()))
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

    /// 原子切换核心组件启用项（后台服务 `router`/`protocol`/`mcp` 与本机 `skills` 双宿主通用）。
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

    /// 确认待确认权限状态（`PendingConfirmation`）插件的完整校验摘要。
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

    /// 彻底卸载插件（双宿主统一分发）。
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

    /// 列出全部插件来源。
    pub async fn sources(&self) -> Result<Vec<SourceInfo>, PluginCenterError> {
        self.admin
            .sources()
            .await
            .map(|s| s.sources)
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
    }

    /// 添加自定义插件来源。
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

    /// 删除自定义插件来源（已安装插件不受影响）。
    pub async fn remove_source(&self, id: &str) -> Result<(), PluginCenterError> {
        self.admin
            .remove_source(id)
            .await
            .map(|_| ())
            .map_err(|e| PluginCenterError::Gateway(e.to_string()))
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

    /// 重新加载插件（双宿主通用）。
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

    /// 读取单个插件的额外授权域名与模块设置（双宿主通用）。
    pub async fn load_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        match host {
            PluginHost::Gateway => {
                let (granted_res, settings_res) = tokio::join!(
                    self.admin.granted_hosts(id),
                    self.admin.settings(id, module)
                );
                let granted_hosts =
                    granted_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
                let settings =
                    settings_res.map_err(|e| PluginCenterError::Gateway(e.to_string()))?;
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

    /// 保存单个插件的额外授权域名与模块设置（双宿主通用）。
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use zenpie_api::{PluginUpdateStatus, RegistryEntryInfo};

    use super::*;
    use crate::plugins::{
        CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot, PluginUpdateDiagnostic,
        RemoteCatalogSnapshot,
    };

    fn sample_row(pinned: bool, update: Option<PluginUpdateStatus>) -> InstalledPluginRow {
        InstalledPluginRow {
            id: "provider-zenmux".into(),
            name: "ZenMux".into(),
            version: "1.0.1".into(),
            kind: "wasm".into(),
            slots: vec!["provider".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "已激活".into(),
            sha256: Some("oldsha".into()),
            update,
            can_rollback: false,
            pinned,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[test]
    fn local_plugins_snapshot_resolves_descriptions_with_catalog_fallback_and_plain_labels() {
        assert_eq!(PluginHost::Gateway.label(), "后台服务");
        assert_eq!(PluginHost::Local.label(), "本机");
        assert_eq!(
            PluginCenterError::LocalUnavailable.to_string(),
            "本机插件环境未就绪"
        );

        let mut diagnostics = BTreeMap::new();
        diagnostics.insert(
            "protocol-hub".into(),
            PluginUpdateDiagnostic {
                switchable_source_id: None,
                replacement_id: Some("protocol-bridge".into()),
                replacement_name: Some("接口协议转换".into()),
                replacement_source_id: Some("official".into()),
                replacement_is_local: false,
            },
        );
        let mut descriptions = BTreeMap::new();
        descriptions.insert("provider-zenmux".into(), "接入 ZenMux 订阅与额度。".into());

        let avail = PluginUpdateStatus::UpdateAvailable {
            id: "provider-zenmux".into(),
            installed: "0.1.0".into(),
            latest: "1.0.2".into(),
            summary: None,
            changelog_url: None,
        };
        let rows = vec![
            sample_row(false, Some(avail.clone())),
            sample_row(true, Some(avail)),
        ];
        let count = rows
            .iter()
            .filter(|p| {
                !p.pinned && matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. }))
            })
            .count();
        assert_eq!(count, 1, "pinned row must never inflate update_count");

        let snap = LocalPluginsSnapshot {
            installed: rows,
            exclusive_slots: Vec::new(),
            update_count: count,
            diagnostics,
            descriptions,
            icons: BTreeMap::new(),
        };
        let remote = RemoteCatalogSnapshot {
            catalog: vec![CatalogPluginRow {
                source_id: "official".into(),
                entry: RegistryEntryInfo {
                    id: "agent-claude".into(),
                    name: "Claude Code".into(),
                    description: "为 Claude Code 同步模型、MCP 工具与技能库。".into(),
                    path: "agents/claude".into(),
                    version: "1.0.0".into(),
                    tag: "agent-claude-v1.0.0".into(),
                    abi_version: "1.0".into(),
                    min_host_version: None,
                    kind: "wasm".into(),
                    targets: vec!["*".into()],
                    slots: Vec::new(),
                    download_url: "https://example.com/a.zenpie-plugin".into(),
                    sha256: "0".repeat(64),
                    published_at: "2026-12-10T00:00:00Z".into(),
                    summary: None,
                    changelog_url: None,
                    deprecated: None,
                    ..RegistryEntryInfo::default()
                },
                host: PluginHost::Local,
                installed: true,
                new_in_registry: false,
                incompatible: None,
            }],
            new_count: 0,
            last_synced_at: Some(1_700_000_000),
            stale: false,
            sources: Vec::new(),
            icons: BTreeMap::new(),
        };

        assert_eq!(
            snap.resolve_description("provider-zenmux", Some(&remote)),
            "接入 ZenMux 订阅与额度。"
        );
        assert_eq!(
            snap.resolve_description("agent-claude", Some(&remote)),
            "为 Claude Code 同步模型、MCP 工具与技能库。"
        );
        assert_eq!(snap.resolve_description("unknown-id", Some(&remote)), "");
        assert_eq!(
            snap.diagnostic("protocol-hub")
                .and_then(|d| d.replacement_id.as_deref()),
            Some("protocol-bridge")
        );
    }
}
