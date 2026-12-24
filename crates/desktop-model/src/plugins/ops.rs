use serde_json::{Value, json};
use zenpie_agent::LocalHost;
use zenpie_api::{RebindSourceResult, SourceInfo, paths};

use super::{PluginCenter, PluginCenterError, PluginDetailSnapshot, PluginHost};

fn gw_err<E: std::fmt::Display>(e: E) -> PluginCenterError {
    PluginCenterError::Gateway(e.to_string())
}
fn loc_err<E: std::fmt::Display>(e: E) -> PluginCenterError {
    PluginCenterError::Local(e.to_string())
}

impl PluginCenter {
    fn clear_sup(&self, id: &str) {
        LocalHost::clear_auto_update_suppression(&self.data_dir, id);
    }

    pub async fn rebind_plugin_source(
        &self,
        id: &str,
        host: PluginHost,
    ) -> Result<String, PluginCenterError> {
        let sid = match host {
            PluginHost::Gateway => self
                .admin
                .post::<_, RebindSourceResult>(&paths::plugin_rebind_source(id), &json!({}))
                .await
                .map(|r| r.source_id)
                .map_err(gw_err)?,
            PluginHost::Local => self
                .local_agent()?
                .rebind_plugin_to_registry_source(id)
                .map_err(loc_err)?,
        };
        self.clear_sup(id);
        Ok(sid)
    }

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
            .map_err(gw_err),
            PluginHost::Local => self
                .local_agent()?
                .set_enabled(id, enabled)
                .await
                .map_err(loc_err),
        }
    }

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
                .map_err(gw_err),
            PluginHost::Local => self
                .local_agent()?
                .switch_exclusive(slot, id)
                .await
                .map_err(loc_err),
        }
    }

    pub async fn confirm_plugin(
        &self,
        id: &str,
        host: PluginHost,
        expected_sha256: &str,
    ) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => {
                self.admin
                    .confirm(id, expected_sha256)
                    .await
                    .map(|_| ())
                    .map_err(gw_err)?;
            }
            PluginHost::Local => {
                self.local_agent()?
                    .confirm(id, expected_sha256)
                    .await
                    .map_err(loc_err)?;
            }
        }
        self.clear_sup(id);
        Ok(())
    }

    pub async fn remove_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => {
                self.admin
                    .remove_plugin(id)
                    .await
                    .map(|_| ())
                    .map_err(gw_err)?;
            }
            PluginHost::Local => {
                self.local_agent()?
                    .remove_plugin(id)
                    .await
                    .map_err(loc_err)?;
            }
        }
        self.clear_sup(id);
        Ok(())
    }

    pub async fn sources(&self) -> Result<Vec<SourceInfo>, PluginCenterError> {
        self.admin
            .sources()
            .await
            .map(|s| s.sources)
            .map_err(gw_err)
    }

    pub async fn add_source(
        &self,
        id: &str,
        repository: &str,
        index_url: Option<&str>,
    ) -> Result<SourceInfo, PluginCenterError> {
        self.admin
            .add_source(id, repository, index_url)
            .await
            .map_err(gw_err)
    }

    pub async fn remove_source(&self, id: &str) -> Result<(), PluginCenterError> {
        self.admin
            .remove_source(id)
            .await
            .map(|_| ())
            .map_err(gw_err)
    }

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
            .map_err(gw_err),
            PluginHost::Local => self.local_agent()?.set_pinned(id, pinned).map_err(loc_err),
        }
    }

    pub async fn reload_plugin(&self, id: &str, host: PluginHost) -> Result<(), PluginCenterError> {
        match host {
            PluginHost::Gateway => self
                .admin
                .reload_plugin(id)
                .await
                .map(|_| ())
                .map_err(gw_err),
            PluginHost::Local => self.local_agent()?.reload_plugin(id).await.map_err(loc_err),
        }
    }

    pub async fn load_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        let (granted_hosts, settings) = match host {
            PluginHost::Gateway => {
                let (g, s) = tokio::join!(
                    self.admin.granted_hosts(id),
                    self.admin.settings(id, module)
                );
                (g.map_err(gw_err)?, s.map_err(gw_err)?)
            }
            PluginHost::Local => (Vec::new(), self.local_agent()?.settings(id, module)),
        };
        Ok(PluginDetailSnapshot {
            id: id.into(),
            host,
            module: module.into(),
            granted_hosts,
            settings,
        })
    }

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
                if let Some(h) = granted_hosts {
                    self.admin.put_granted_hosts(id, h).await.map_err(gw_err)?;
                }
                self.admin
                    .put_settings(id, module, settings)
                    .await
                    .map_err(gw_err)?;
            }
            PluginHost::Local => self
                .local_agent()?
                .set_settings(id, module, settings.clone())
                .map_err(loc_err)?,
        }
        self.load_plugin_detail(id, host, module).await
    }

    pub async fn rollback(&self, id: &str, host: PluginHost) -> Result<String, PluginCenterError> {
        let ver = match host {
            PluginHost::Gateway => self
                .admin
                .rollback_plugin(id)
                .await
                .map(|r| r.version)
                .map_err(gw_err)?,
            PluginHost::Local => self
                .local_agent()?
                .rollback_plugin(id)
                .await
                .map_err(loc_err)?,
        };
        self.clear_sup(id);
        Ok(ver)
    }
}
