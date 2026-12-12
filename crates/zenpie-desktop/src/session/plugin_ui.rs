//! 插件声明式 UI (`zenpie-decl 1.1`) 异步拉取与动作调用执行器。

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;

use super::Update;
use super::views::{build_plugin_action_call, fetch_plugin_ui, push_runtime_views};
use crate::client::AdminClient;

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
        let call = build_plugin_action_call(&action_id, payload);
        let is_local = local_host
            .as_deref()
            .is_some_and(|h| h.plugins().iter().any(|p| p.id == plugin_id));
        let invoke_res: Result<serde_json::Value, String> = if is_local {
            let host = local_host.as_deref().expect("checked is_local");
            match host
                .ui_call(
                    &plugin_id,
                    "invoke-action",
                    serde_json::json!({ "module": "default", "call": call }),
                )
                .await
            {
                Ok(v) => Ok(v),
                Err(local_err) => admin
                    .plugin_ui_invoke_action(&plugin_id, "default", &call)
                    .await
                    .map_err(|_| local_err.to_string()),
            }
        } else {
            match admin
                .plugin_ui_invoke_action(&plugin_id, "default", &call)
                .await
            {
                Ok(v) => Ok(v),
                Err(gw_err) => {
                    if let Some(host) = local_host.as_deref() {
                        host.ui_call(
                            &plugin_id,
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
        };
        match invoke_res {
            Ok(res) => {
                let msg = res
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("已执行插件 {plugin_id} 操作 {action_id}"));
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
                    result: res.clone(),
                });
                let _ = tx.send(Update::PluginActionRunning {
                    plugin_id: plugin_id.clone(),
                    action_id: None,
                });
                push_runtime_views(&admin, local_host.as_deref(), &data_dir, &tx).await;
                if res.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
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
