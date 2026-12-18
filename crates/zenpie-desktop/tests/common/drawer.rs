use serde_json::Value;
use zenpie_desktop::plugins::{PluginDetailSnapshot, PluginDrawerResponse, PluginHost};

pub fn detail_reply_in(
    id: &str,
    module: &str,
    settings: Value,
    granted_hosts: Vec<String>,
) -> Result<PluginDrawerResponse, String> {
    Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
        id: id.into(),
        host: PluginHost::Gateway,
        module: module.into(),
        granted_hosts,
        settings,
    }))
}
