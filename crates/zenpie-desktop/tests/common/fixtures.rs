use serde_json::Value;
use zenpie_desktop::plugins::{InstalledPluginRow, PluginHost};

pub fn sample_installed(id: &str, name: &str, slot: &str, version: &str) -> InstalledPluginRow {
    let slots = vec![slot.to_string()];
    InstalledPluginRow {
        id: id.into(),
        name: name.into(),
        version: version.into(),
        kind: "wasm".into(),
        host: PluginHost::for_slots(&slots),
        slots,
        source: "official".into(),
        enabled: true,
        active: true,
        state_label: "已激活".into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: Value::Null,
    }
}
