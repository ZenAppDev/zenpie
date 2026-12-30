use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;

use super::Update;
use super::plugin_sync::{push_plugins_local, spawn_catalog_sync};
use super::views::{build_plugin_action_call, fetch_plugin_ui, push_runtime_views, snapshot};
use super::worker::WorkspaceRuntime;
use crate::client::AdminClient;
use crate::hub::{CustomProviderPresetsMeta, parse_custom_provider_presets};
use crate::i18n::{HostKey, host_f, host_t};
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse};
use crate::protocol_meta::{
    ProtocolCatalogMeta, ProtocolSnippetsMeta, parse_protocol_catalog_meta,
    parse_protocol_snippets_meta,
};

fn parse_action_meta<T: for<'de> deser::Deserialize<'de> + Default>(
    mut value: zenpie_x::json::Value,
) -> T {
    if value.get("ok").and_then(zenpie_x::json::Value::as_bool) == Some(false) {
        return T::default();
    }
    let root = value
        .as_object_mut()
        .and_then(|m| m.remove("data"))
        .unwrap_or(value);
    zenpie_x::json::from_value(root).unwrap_or_default()
}

pub async fn fetch_mcp_curated_meta(admin: &AdminClient, plugin_id: &str) -> McpCuratedCatalogMeta {
    admin
        .plugin_curated_meta(plugin_id, "mcp_curated", None)
        .await
        .map(parse_action_meta)
        .unwrap_or_default()
}

pub async fn fetch_skills_curated_meta(
    admin: &AdminClient,
    plugin_id: &str,
) -> SkillsCuratedCatalogMeta {
    admin
        .plugin_curated_meta(plugin_id, "skills_curated", None)
        .await
        .map(parse_action_meta)
        .unwrap_or_default()
}

pub async fn fetch_protocol_meta(
    admin: &AdminClient,
    plugin_id: &str,
    base_url: &str,
) -> (Option<ProtocolCatalogMeta>, Option<ProtocolSnippetsMeta>) {
    let Ok(val) = admin
        .plugin_curated_meta(plugin_id, "protocol", Some(base_url))
        .await
    else {
        return (None, None);
    };
    let cat = val
        .get("catalog")
        .filter(|v| !v.is_null())
        .and_then(parse_protocol_catalog_meta);
    let snip = val
        .get("snippets")
        .filter(|v| !v.is_null())
        .and_then(parse_protocol_snippets_meta);
    (cat, snip)
}

pub async fn fetch_custom_provider_presets(
    admin: &AdminClient,
    plugin_id: &str,
) -> Option<CustomProviderPresetsMeta> {
    let val = admin
        .plugin_curated_meta(plugin_id, "custom_provider_presets", None)
        .await
        .ok()?;
    let base = val.get("base").filter(|v| !v.is_null())?;
    let mut meta = parse_custom_provider_presets(base);
    if let Some(cat_val) = val.get("catalog").filter(|v| !v.is_null()) {
        let root = cat_val.get("data").unwrap_or(cat_val);
        let extra_raw = root
            .get("providers")
            .or_else(|| root.get("templates"))
            .and_then(zenpie_x::json::Value::as_array);
        if let Some(arr) = extra_raw {
            let mut seen: std::collections::BTreeSet<String> = meta
                .builtins
                .iter()
                .chain(meta.templates.iter())
                .map(|p| p.id.to_ascii_lowercase())
                .collect();
            for item in arr {
                if let Ok(mut preset) =
                    zenpie_x::json::from_value::<crate::hub::CustomProviderPreset>(item.clone())
                {
                    preset.id = preset.id.trim().to_string();
                    preset.base_url = preset.base_url.trim().to_string();
                    if preset.id.is_empty() || preset.base_url.is_empty() {
                        continue;
                    }
                    if preset.label.trim().is_empty() {
                        preset.label = preset.id.clone();
                    } else {
                        preset.label = preset.label.trim().to_string();
                    }
                    if preset.kind.trim().is_empty() {
                        preset.kind = "openai".to_string();
                    }
                    if seen.insert(preset.id.to_ascii_lowercase()) {
                        meta.templates.push(preset);
                    }
                }
            }
        }
    }
    Some(meta)
}

macro_rules! spawn_meta {
    ($fn_name:ident, $fetch:ident, $variant:ident) => {
        pub fn $fn_name(admin: AdminClient, tx: UnboundedSender<Update>, plugin_id: String) {
            tokio::spawn(async move {
                let meta = $fetch(&admin, &plugin_id).await;
                let _ = tx.send(Update::$variant {
                    plugin_id: Some(plugin_id),
                    meta,
                });
            });
        }
    };
}

spawn_meta!(
    spawn_load_mcp_curated_meta,
    fetch_mcp_curated_meta,
    McpCuratedMeta
);
spawn_meta!(
    spawn_load_skills_curated_meta,
    fetch_skills_curated_meta,
    SkillsCuratedMeta
);
spawn_meta!(
    spawn_load_custom_provider_presets,
    fetch_custom_provider_presets,
    CustomProviderPresets
);

pub fn spawn_load_protocol_meta(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    plugin_id: String,
    base_url: String,
) {
    tokio::spawn(async move {
        let (catalog, snippets) = fetch_protocol_meta(&admin, &plugin_id, &base_url).await;
        let _ = tx.send(Update::ProtocolMeta {
            plugin_id: Some(plugin_id),
            catalog,
            snippets,
        });
    });
}

pub fn spawn_load_plugin_ui(admin: AdminClient, tx: UnboundedSender<Update>, plugin_id: String) {
    let _ = tx.send(Update::PluginUiLoading {
        plugin_id: plugin_id.clone(),
        loading: true,
    });
    tokio::spawn(async move {
        let ((describe, status_view, error), pools_res) =
            tokio::join!(fetch_plugin_ui(&admin, &plugin_id), admin.keypools());
        if let Ok(pools) = pools_res {
            let _ = tx.send(Update::KeyPools(pools));
        }
        let _ = tx.send(Update::PluginUiLoaded {
            plugin_id: plugin_id.clone(),
            describe,
            status_view,
            error,
        });
        let _ = tx.send(Update::PluginUiLoading {
            plugin_id,
            loading: false,
        });
    });
}

pub fn spawn_invoke_plugin_action(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    plugin_id: String,
    action_id: String,
    payload: zenpie_x::json::Value,
) {
    let _ = tx.send(Update::PluginActionRunning {
        plugin_id: plugin_id.clone(),
        action_id: Some(action_id.clone()),
    });
    tokio::spawn(async move {
        let call = build_plugin_action_call(&action_id, payload);
        match admin
            .plugin_ui_invoke_action(&plugin_id, "default", &call)
            .await
        {
            Ok(res) => {
                let msg = res
                    .get("message")
                    .and_then(zenpie_x::json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        host_f(
                            HostKey::PuiActionDone,
                            &[("plugin", &plugin_id), ("action", &action_id)],
                        )
                    });
                let is_err = res.get("ok").and_then(zenpie_x::json::Value::as_bool) == Some(false);
                let (describe, status_view, error) = fetch_plugin_ui(&admin, &plugin_id).await;
                let _ = tx.send(Update::PluginUiLoaded {
                    plugin_id: plugin_id.clone(),
                    describe,
                    status_view,
                    error,
                });
                let _ = tx.send(Update::PluginActionResult {
                    plugin_id: plugin_id.clone(),
                    action_id,
                    result: res,
                });
                let _ = tx.send(Update::PluginActionRunning {
                    plugin_id,
                    action_id: None,
                });
                push_runtime_views(&admin, &tx).await;
                let _ = tx.send(if is_err {
                    Update::Error(msg)
                } else {
                    Update::Notice(msg)
                });
            }
            Err(e) => {
                let detail = e.to_string();
                let err_msg = host_f(
                    HostKey::PuiActionFailed,
                    &[
                        ("plugin", &plugin_id),
                        ("action", &action_id),
                        ("detail", &detail),
                    ],
                );
                let _ = tx.send(Update::PluginActionResult {
                    plugin_id: plugin_id.clone(),
                    action_id,
                    result: zenpie_x::json::json!({ "ok": false, "message": err_msg }),
                });
                let _ = tx.send(Update::PluginActionRunning {
                    plugin_id,
                    action_id: None,
                });
                let _ = tx.send(Update::Error(err_msg));
            }
        }
    });
}

pub async fn handle_plugin_drawer_action(
    rt: &mut WorkspaceRuntime,
    request: PluginDrawerRequest,
    reply: Sender<Result<PluginDrawerResponse, String>>,
    tx: &UnboundedSender<Update>,
) {
    let Some(gw) = rt.active_gateway().cloned() else {
        let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
        rt.wake_ui();
        return;
    };
    match request {
        PluginDrawerRequest::ListSources => {
            let out = gw
                .plugins
                .sources()
                .await
                .map(PluginDrawerResponse::Sources)
                .map_err(|e| e.to_string());
            let _ = reply.send(out);
            rt.wake_ui();
        }
        PluginDrawerRequest::AddSource {
            id,
            repository,
            index_url,
        } => {
            let out = match gw
                .plugins
                .add_source(&id, &repository, index_url.as_deref())
                .await
            {
                Ok(_) => {
                    let _ = tx.send(Update::Notice(host_f(
                        HostKey::PuiSourceAdded,
                        &[("id", &id)],
                    )));
                    if let Some(ctx) = rt.make_sync_ctx(tx) {
                        spawn_catalog_sync(ctx, true, false);
                    }
                    gw.plugins
                        .sources()
                        .await
                        .map(PluginDrawerResponse::Sources)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = reply.send(out);
            rt.wake_ui();
        }
        PluginDrawerRequest::RemoveSource { id } => {
            let out = match gw.plugins.remove_source(&id).await {
                Ok(()) => {
                    let _ = tx.send(Update::Notice(host_f(
                        HostKey::PuiSourceRemoved,
                        &[("id", &id)],
                    )));
                    push_plugins_local(&gw.plugins, false, tx).await;
                    gw.plugins
                        .sources()
                        .await
                        .map(PluginDrawerResponse::Sources)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = reply.send(out);
            rt.wake_ui();
        }
        PluginDrawerRequest::PreviewInstallRepo { repository } => {
            let out = match gw.plugins.preview_install_repo(&repository).await {
                Ok(dialog) => {
                    let _ = tx.send(Update::Approval(dialog));
                    Ok(PluginDrawerResponse::PreviewReady)
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = reply.send(out);
            rt.wake_ui();
        }
        PluginDrawerRequest::LoadDetail {
            id,
            host: h,
            module,
        } => {
            let (plugins, wake_slot) = (gw.plugins.clone(), rt.wake_slot.clone());
            tokio::spawn(async move {
                let out = match tokio::time::timeout(
                    Duration::from_secs(15),
                    plugins.load_plugin_detail(&id, h, &module),
                )
                .await
                {
                    Ok(res) => res
                        .map(PluginDrawerResponse::Detail)
                        .map_err(|e| e.to_string()),
                    Err(_) => Err(host_t(HostKey::PuiLoadTimeout).into()),
                };
                let _ = reply.send(out);
                super::notify_wake_slot(&wake_slot);
            });
        }
        PluginDrawerRequest::SaveDetail {
            id,
            host: h,
            module,
            granted_hosts,
            settings,
        } => {
            match gw
                .plugins
                .save_plugin_detail(&id, h, &module, granted_hosts.as_deref(), &settings)
                .await
            {
                Ok(detail) => {
                    let _ = reply.send(Ok(PluginDrawerResponse::Detail(detail)));
                    rt.wake_ui();
                    let _ = tx.send(Update::Notice(host_f(
                        HostKey::PuiSavedSettings,
                        &[("id", &id)],
                    )));
                    if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&gw.admin, tx).await;
                    let (describe, status_view, error) = fetch_plugin_ui(&gw.admin, &id).await;
                    let _ = tx.send(Update::PluginUiLoaded {
                        plugin_id: id,
                        describe,
                        status_view,
                        error,
                    });
                }
                Err(e) => {
                    let _ = reply.send(Err(e.to_string()));
                    rt.wake_ui();
                }
            }
        }
    }
}
