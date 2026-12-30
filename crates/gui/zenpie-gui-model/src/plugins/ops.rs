use zenpie_api::SourceInfo;
use zenpie_x::json::Value;

use super::{PluginCenter, PluginCenterError, PluginDetailSnapshot, PluginHost};
use crate::i18n::{HostKey, host_t};

fn gw_err<E: std::fmt::Display>(e: E) -> PluginCenterError {
    PluginCenterError::Gateway(e.to_string())
}

impl PluginCenter {
    pub async fn set_enabled(
        &self,
        id: &str,
        _host: PluginHost,
        enabled: bool,
    ) -> Result<(), PluginCenterError> {
        if enabled {
            self.admin.enable(id).await
        } else {
            self.admin.disable(id).await
        }
        .map(|_| ())
        .map_err(gw_err)
    }

    pub async fn switch_exclusive(
        &self,
        id: &str,
        _slot: &str,
        _host: PluginHost,
    ) -> Result<(), PluginCenterError> {
        self.admin
            .activate_exclusive(id)
            .await
            .map(|_| ())
            .map_err(gw_err)
    }

    pub async fn confirm_plugin(
        &self,
        id: &str,
        _host: PluginHost,
        expected_sha256: &str,
    ) -> Result<(), PluginCenterError> {
        self.admin
            .confirm(id, expected_sha256)
            .await
            .map(|_| ())
            .map_err(gw_err)
    }

    pub async fn remove_plugin(
        &self,
        id: &str,
        _host: PluginHost,
    ) -> Result<(), PluginCenterError> {
        self.admin
            .remove_plugin(id)
            .await
            .map(|_| ())
            .map_err(gw_err)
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
        _host: PluginHost,
        pinned: bool,
    ) -> Result<(), PluginCenterError> {
        if pinned {
            self.admin.pin_plugin(id).await
        } else {
            self.admin.unpin_plugin(id).await
        }
        .map(|_| ())
        .map_err(gw_err)
    }

    pub async fn reload_plugin(
        &self,
        id: &str,
        _host: PluginHost,
    ) -> Result<(), PluginCenterError> {
        self.admin
            .reload_plugin(id)
            .await
            .map(|_| ())
            .map_err(gw_err)
    }

    pub async fn load_plugin_detail(
        &self,
        id: &str,
        host: PluginHost,
        module: &str,
    ) -> Result<PluginDetailSnapshot, PluginCenterError> {
        let (g, s) = tokio::join!(
            self.admin.granted_hosts(id),
            self.admin.settings(id, module)
        );
        Ok(PluginDetailSnapshot {
            id: id.into(),
            host,
            module: module.into(),
            granted_hosts: g.unwrap_or_default(),
            settings: s.map_err(gw_err)?,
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
                host_t(HostKey::PluginsSettingsMustBeObject).into(),
            ));
        }
        if let Some(h) = granted_hosts
            && host == PluginHost::Gateway
        {
            self.admin.put_granted_hosts(id, h).await.map_err(gw_err)?;
        }
        self.admin
            .put_settings(id, module, settings)
            .await
            .map_err(gw_err)?;
        self.load_plugin_detail(id, host, module).await
    }

    pub async fn rollback(&self, id: &str, _host: PluginHost) -> Result<String, PluginCenterError> {
        self.admin
            .rollback_plugin(id)
            .await
            .map(|r| r.version)
            .map_err(gw_err)
    }
}
