//! 插件声明式 UI (`zenpie-decl 1.1`) 异步拉取与动作调用执行器。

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
use crate::ui::protocol::{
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
    serde_json::from_value(root).unwrap_or_default()
}

pub(super) async fn invoke_plugin_action_any(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
    action_id: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let call = build_plugin_action_call(action_id, payload);
    if let Some(host) = local_host.filter(|h| h.has_plugin(plugin_id)) {
        match host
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
        }
    } else {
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
}

pub(super) async fn fetch_mcp_curated_meta(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> McpCuratedCatalogMeta {
    match invoke_plugin_action_any(
        admin,
        local_host,
        plugin_id,
        "mcp-curated-meta",
        serde_json::json!({}),
    )
    .await
    {
        Ok(val) => parse_action_meta(val),
        Err(_) => McpCuratedCatalogMeta::default(),
    }
}

pub(super) async fn fetch_skills_curated_meta(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> SkillsCuratedCatalogMeta {
    match invoke_plugin_action_any(
        admin,
        local_host,
        plugin_id,
        "skills-curated-meta",
        serde_json::json!({}),
    )
    .await
    {
        Ok(val) => parse_action_meta(val),
        Err(_) => SkillsCuratedCatalogMeta::default(),
    }
}

pub(super) async fn fetch_protocol_meta(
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
            payload.clone(),
        ),
        invoke_plugin_action_any(admin, local_host, plugin_id, "protocol-snippets", payload),
    );
    let catalog = cat_res.ok().and_then(|v| parse_protocol_catalog_meta(&v));
    let snippets = snip_res.ok().and_then(|v| parse_protocol_snippets_meta(&v));
    (catalog, snippets)
}

pub(super) async fn fetch_custom_provider_presets(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> Option<CustomProviderPresetsMeta> {
    let val = invoke_plugin_action_any(
        admin,
        local_host,
        plugin_id,
        "list_presets",
        serde_json::json!({}),
    )
    .await
    .ok()?;
    Some(parse_custom_provider_presets(&val))
}

pub(super) fn spawn_load_mcp_curated_meta(
    admin: AdminClient,
    local_host: Option<Arc<LocalHost>>,
    tx: UnboundedSender<Update>,
    plugin_id: String,
) {
    tokio::spawn(async move {
        let meta = fetch_mcp_curated_meta(&admin, local_host.as_deref(), &plugin_id).await;
        let _ = tx.send(Update::McpCuratedMeta {
            plugin_id: Some(plugin_id),
            meta,
        });
    });
}

pub(super) fn spawn_load_skills_curated_meta(
    admin: AdminClient,
    local_host: Option<Arc<LocalHost>>,
    tx: UnboundedSender<Update>,
    plugin_id: String,
) {
    tokio::spawn(async move {
        let meta = fetch_skills_curated_meta(&admin, local_host.as_deref(), &plugin_id).await;
        let _ = tx.send(Update::SkillsCuratedMeta {
            plugin_id: Some(plugin_id),
            meta,
        });
    });
}

pub(super) fn spawn_load_protocol_meta(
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

pub(super) fn spawn_load_custom_provider_presets(
    admin: AdminClient,
    local_host: Option<Arc<LocalHost>>,
    tx: UnboundedSender<Update>,
    plugin_id: String,
) {
    tokio::spawn(async move {
        let meta = fetch_custom_provider_presets(&admin, local_host.as_deref(), &plugin_id).await;
        let _ = tx.send(Update::CustomProviderPresets {
            plugin_id: Some(plugin_id),
            meta,
        });
    });
}

/// 并发拉取插件的 `PluginUiDescribe`、`StatusView` 与最新 `keypools`（确保打开任意插件抽屉时密钥与表单即时同步）。
pub(super) fn spawn_load_plugin_ui(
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

/// 异步执行插件声明式动作，跟踪运行态、回传通用结果载荷并即时刷新插件 UI 与运行时视图。
pub(super) fn spawn_invoke_plugin_action(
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
        let invoke_res = invoke_plugin_action_any(
            &admin,
            local_host.as_deref(),
            &plugin_id,
            &action_id,
            payload,
        )
        .await;
        match invoke_res {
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
                    action_id: action_id.clone(),
                    result: res,
                });
                let _ = tx.send(Update::PluginActionRunning {
                    plugin_id: plugin_id.clone(),
                    action_id: None,
                });
                push_runtime_views(&admin, local_host.as_deref(), &data_dir, &tx).await;
                if is_err {
                    let _ = tx.send(Update::Error(msg));
                } else {
                    let _ = tx.send(Update::Notice(msg));
                }
            }
            Err(e) => {
                let err_msg = format!("执行插件 {plugin_id} 操作 {action_id} 失败：{e}");
                let _ = tx.send(Update::PluginActionResult {
                    plugin_id: plugin_id.clone(),
                    action_id: action_id.clone(),
                    result: serde_json::json!({
                        "ok": false,
                        "message": err_msg,
                    }),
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

/// 处理插件管理抽屉与详情检查器发出的同步/异步 RPC（来源管理、仓库安装预览、详情读写）。
pub(super) async fn handle_plugin_drawer_action(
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
            let plugins = rt.plugins.clone();
            let wake_slot = rt.wake_slot.clone();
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
