use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_agent::LocalHost;

use super::Update;
use super::plugin_sync::{push_plugins_local, spawn_catalog_sync};
use super::views::{
    build_plugin_action_call, fetch_plugin_ui, push_runtime_views,
    resolve_local_ui_fallback_plugin, snapshot,
};
use super::worker::WorkspaceRuntime;
use crate::client::AdminClient;
use crate::hub::{CustomProviderPresetsMeta, parse_custom_provider_presets};
use crate::matrix::catalog::McpCuratedCatalogMeta;
use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse};
use crate::protocol_meta::{
    ProtocolCatalogMeta, ProtocolSnippetsMeta, parse_protocol_catalog_meta,
    parse_protocol_snippets_meta,
};

fn parse_action_meta<T: serde::de::DeserializeOwned + Default>(mut value: serde_json::Value) -> T {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return T::default();
    }
    let root = value
        .as_object_mut()
        .and_then(|m| m.remove("data"))
        .unwrap_or(value);
    zenpie_x::json::from_value(root).unwrap_or_default()
}

pub async fn invoke_plugin_action_any(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
    action_id: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let call = build_plugin_action_call(action_id, payload);
    if let Some(host) = local_host.filter(|h| h.has_plugin(plugin_id)) {
        return match host
            .ui_call(
                plugin_id,
                "invoke-action",
                serde_json::json!({ "module": "default", "call": call }),
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(local_err) => admin
                .plugin_ui_invoke_action(plugin_id, "default", &call)
                .await
                .map_err(|_| local_err.to_string()),
        };
    }
    match admin
        .plugin_ui_invoke_action(plugin_id, "default", &call)
        .await
    {
        Ok(v) => Ok(v),
        Err(gw_err) => {
            if let Some(host) = local_host
                && let Some(fallback_pid) = resolve_local_ui_fallback_plugin(host, plugin_id)
            {
                host.ui_call(
                    &fallback_pid,
                    "invoke-action",
                    serde_json::json!({ "module": "default", "call": call }),
                )
                .await
                .map_err(|_| gw_err.to_string())
            } else {
                Err(gw_err.to_string())
            }
        }
    }
}

pub async fn fetch_mcp_curated_meta(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> McpCuratedCatalogMeta {
    invoke_plugin_action_any(
        admin,
        local_host,
        plugin_id,
        "mcp-curated-meta",
        serde_json::json!({}),
    )
    .await
    .map(parse_action_meta)
    .unwrap_or_default()
}

pub async fn fetch_skills_curated_meta(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> SkillsCuratedCatalogMeta {
    invoke_plugin_action_any(
        admin,
        local_host,
        plugin_id,
        "skills-curated-meta",
        serde_json::json!({}),
    )
    .await
    .map(parse_action_meta)
    .unwrap_or_default()
}

pub async fn fetch_protocol_meta(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
    base_url: &str,
) -> (Option<ProtocolCatalogMeta>, Option<ProtocolSnippetsMeta>) {
    let payload = serde_json::json!({ "base_url": base_url });
    let (cat_res, snip_res) = tokio::join!(
        invoke_plugin_action_any(
            admin,
            local_host,
            plugin_id,
            "protocol-catalog",
            payload.clone()
        ),
        invoke_plugin_action_any(admin, local_host, plugin_id, "protocol-snippets", payload),
    );
    (
        cat_res.ok().and_then(|v| parse_protocol_catalog_meta(&v)),
        snip_res.ok().and_then(|v| parse_protocol_snippets_meta(&v)),
    )
}

pub async fn fetch_custom_provider_presets(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> Option<CustomProviderPresetsMeta> {
    let (base_res, catalog_res) = tokio::join!(
        invoke_plugin_action_any(
            admin,
            local_host,
            plugin_id,
            "list_presets",
            serde_json::json!({}),
        ),
        invoke_plugin_action_any(
            admin,
            local_host,
            "tools-model-catalog",
            "model-catalog-providers",
            serde_json::json!({}),
        ),
    );
    let mut meta = parse_custom_provider_presets(&base_res.ok()?);
    if let Ok(cat_val) = catalog_res {
        let root = cat_val.get("data").unwrap_or(&cat_val);
        let extra_raw = root
            .get("providers")
            .or_else(|| root.get("templates"))
            .and_then(serde_json::Value::as_array);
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
        pub fn $fn_name(
            admin: AdminClient,
            local_host: Option<Arc<LocalHost>>,
            tx: UnboundedSender<Update>,
            plugin_id: String,
        ) {
            tokio::spawn(async move {
                let meta = $fetch(&admin, local_host.as_deref(), &plugin_id).await;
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
    local_host: Option<Arc<LocalHost>>,
    tx: UnboundedSender<Update>,
    plugin_id: String,
    base_url: String,
) {
    tokio::spawn(async move {
        let (catalog, snippets) =
            fetch_protocol_meta(&admin, local_host.as_deref(), &plugin_id, &base_url).await;
        let _ = tx.send(Update::ProtocolMeta {
            plugin_id: Some(plugin_id),
            catalog,
            snippets,
        });
    });
}

pub fn spawn_load_plugin_ui(
    admin: AdminClient,
    local_host: Option<Arc<LocalHost>>,
    tx: UnboundedSender<Update>,
    plugin_id: String,
) {
    let _ = tx.send(Update::PluginUiLoading {
        plugin_id: plugin_id.clone(),
        loading: true,
    });
    tokio::spawn(async move {
        let ((describe, status_view, error), pools_res) = tokio::join!(
            fetch_plugin_ui(&admin, local_host.as_deref(), &plugin_id),
            admin.keypools()
        );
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
    local_host: Option<Arc<LocalHost>>,
    data_dir: PathBuf,
    tx: UnboundedSender<Update>,
    plugin_id: String,
    action_id: String,
    payload: serde_json::Value,
) {
    let _ = tx.send(Update::PluginActionRunning {
        plugin_id: plugin_id.clone(),
        action_id: Some(action_id.clone()),
    });
    tokio::spawn(async move {
        match invoke_plugin_action_any(
            &admin,
            local_host.as_deref(),
            &plugin_id,
            &action_id,
            payload,
        )
        .await
        {
            Ok(res) => {
                let msg = res
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("已执行插件 {plugin_id} 操作 {action_id}"));
                let is_err = res.get("ok").and_then(serde_json::Value::as_bool) == Some(false);
                let (describe, status_view, error) =
                    fetch_plugin_ui(&admin, local_host.as_deref(), &plugin_id).await;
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
                push_runtime_views(&admin, local_host.as_deref(), &data_dir, &tx).await;
                let _ = tx.send(if is_err {
                    Update::Error(msg)
                } else {
                    Update::Notice(msg)
                });
            }
            Err(e) => {
                let err_msg = format!("执行插件 {plugin_id} 操作 {action_id} 失败：{e}");
                let _ = tx.send(Update::PluginActionResult {
                    plugin_id: plugin_id.clone(),
                    action_id,
                    result: serde_json::json!({ "ok": false, "message": err_msg }),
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
    reply: oneshot::Sender<Result<PluginDrawerResponse, String>>,
    tx: &UnboundedSender<Update>,
) {
    match request {
        PluginDrawerRequest::ListSources => {
            let out = rt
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
            let out = match rt
                .plugins
                .add_source(&id, &repository, index_url.as_deref())
                .await
            {
                Ok(_) => {
                    let _ = tx.send(Update::Notice(format!("已添加插件来源 {id}")));
                    spawn_catalog_sync(rt.make_sync_ctx(tx), true, false);
                    rt.plugins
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
            let out = match rt.plugins.remove_source(&id).await {
                Ok(()) => {
                    let _ = tx.send(Update::Notice(format!("已移除插件来源 {id}")));
                    push_plugins_local(&rt.plugins, false, tx).await;
                    rt.plugins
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
            let out = match rt.plugins.preview_install_repo(&repository).await {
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
            let (plugins, wake_slot) = (rt.plugins.clone(), rt.wake_slot.clone());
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
                    Err(_) => Err("读取插件配置超时，请点击右上角刷新重试".into()),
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
            match rt
                .plugins
                .save_plugin_detail(&id, h, &module, granted_hosts.as_deref(), &settings)
                .await
            {
                Ok(detail) => {
                    let _ = reply.send(Ok(PluginDrawerResponse::Detail(detail)));
                    rt.wake_ui();
                    let _ = tx.send(Update::Notice(format!("已保存 {id} 权限与设置")));
                    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    let (describe, status_view, error) =
                        fetch_plugin_ui(&rt.admin, rt.active_local_host(), &id).await;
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
