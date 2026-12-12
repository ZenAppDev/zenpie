//! 插件声明式 UI (`zenpie-decl 1.1`) 异步拉取与动作调用执行器。

use std::path::{Component, Path, PathBuf};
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

/// 校验浏览器扩展下载文件名：仅允许安全 ASCII basename 且以 `.zip` 结尾。
fn validate_safe_zip_filename(raw: &str) -> Result<&str, String> {
    const MAX_FILENAME_LEN: usize = 128;
    if raw.is_empty() {
        return Err("文件名不能为空".into());
    }
    if raw.len() > MAX_FILENAME_LEN {
        return Err(format!("文件名过长（超过 {MAX_FILENAME_LEN} 字节）"));
    }
    let Some(stem) = raw.strip_suffix(".zip") else {
        return Err(format!("仅允许保存 .zip 文件，已拒绝 `{raw}`"));
    };
    if stem.is_empty() || raw.starts_with('.') || stem.ends_with('.') || raw.contains("..") {
        return Err(format!("文件名不合法，已拒绝 `{raw}`"));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(format!(
            "文件名包含非法字符（仅允许 ASCII 字母、数字及 .-_），已拒绝 `{raw}`"
        ));
    }
    let mut comps = Path::new(raw).components();
    if !matches!(comps.next(), Some(Component::Normal(name)) if name == raw)
        || comps.next().is_some()
    {
        return Err(format!("仅允许安全 basename，已拒绝 `{raw}`"));
    }
    let base_stem = stem.split('.').next().unwrap_or("");
    if is_windows_reserved_name(base_stem) {
        return Err(format!("文件名命中系统保留名称，已拒绝 `{raw}`"));
    }
    Ok(raw)
}

fn is_windows_reserved_name(name: &str) -> bool {
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
        || (name.len() == 4
            && (name[..3].eq_ignore_ascii_case("COM") || name[..3].eq_ignore_ascii_case("LPT"))
            && matches!(name.as_bytes()[3], b'1'..=b'9'))
}

/// 解析浏览器扩展 Zip 落盘目录：优先使用 `<home>/Downloads`（存在时），否则回退到 `<data_dir>/downloads`。
pub(super) fn resolve_browser_extension_download_dir(
    home_dir: Option<&Path>,
    data_dir: &Path,
) -> PathBuf {
    if let Some(home) = home_dir {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
    }
    data_dir.join("downloads")
}

fn action_succeeded(res: &serde_json::Value) -> bool {
    let Some(obj) = res.as_object() else {
        return false;
    };
    if obj.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return false;
    }
    if obj.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
        return false;
    }
    true
}

fn mark_download_failed(obj: &mut serde_json::Map<String, serde_json::Value>, message: String) {
    obj.insert("ok".into(), serde_json::Value::Bool(false));
    if obj.contains_key("success") {
        obj.insert("success".into(), serde_json::Value::Bool(false));
    }
    obj.remove("error");
    obj.remove("saved_path");
    obj.insert("message".into(), serde_json::Value::String(message));
}

/// 若插件动作成功且结果同时包含 `download_path` 与 `filename`，自动下载浏览器扩展 Zip 并安全落盘。
///
/// 严格限制仅允许 [`zenpie_api::paths::BROWSER_EXTENSION_ZIP`] 与安全 `.zip` basename，
/// 防止任意插件诱导桌面端访问其他管理接口或写入任意路径。
pub(super) async fn maybe_download_plugin_action_zip(
    admin: &AdminClient,
    home_dir: Option<&Path>,
    data_dir: &Path,
    mut res: serde_json::Value,
) -> serde_json::Value {
    if !action_succeeded(&res) {
        return res;
    }
    let Some(obj) = res.as_object_mut() else {
        return res;
    };
    let has_download_path = obj.get("download_path").is_some_and(|v| !v.is_null());
    let has_filename = obj.get("filename").is_some_and(|v| !v.is_null());
    if !(has_download_path && has_filename) {
        return res;
    }

    let download_path = match obj.get("download_path").and_then(serde_json::Value::as_str) {
        Some(p) if p == zenpie_api::paths::BROWSER_EXTENSION_ZIP => p.to_string(),
        Some(p) => {
            mark_download_failed(
                obj,
                format!(
                    "拒绝下载浏览器扩展：不允许的管理路径 `{p}`（仅允许 `{}`）",
                    zenpie_api::paths::BROWSER_EXTENSION_ZIP
                ),
            );
            return res;
        }
        None => {
            mark_download_failed(obj, "拒绝下载浏览器扩展：download_path 必须为字符串".into());
            return res;
        }
    };

    let filename = match obj.get("filename").and_then(serde_json::Value::as_str) {
        Some(raw) => match validate_safe_zip_filename(raw) {
            Ok(safe) => safe.to_string(),
            Err(reason) => {
                mark_download_failed(obj, format!("拒绝保存浏览器扩展：{reason}"));
                return res;
            }
        },
        None => {
            mark_download_failed(obj, "拒绝保存浏览器扩展：filename 必须为字符串".into());
            return res;
        }
    };

    let bytes = match admin.download_browser_extension_zip(&download_path).await {
        Ok(b) => b,
        Err(e) => {
            mark_download_failed(obj, format!("下载浏览器扩展压缩包失败：{e}"));
            return res;
        }
    };

    let save_dir = resolve_browser_extension_download_dir(home_dir, data_dir);
    let dest = save_dir.join(&filename);
    let save_dest = dest.clone();
    let write_res = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        std::fs::create_dir_all(&save_dir)?;
        zenpie_x::atomic_write(&save_dest, &bytes)
    })
    .await;

    match write_res {
        Ok(Ok(())) => {
            let saved_path = dest.display().to_string();
            obj.insert("ok".into(), serde_json::Value::Bool(true));
            obj.insert(
                "saved_path".into(),
                serde_json::Value::String(saved_path.clone()),
            );
            obj.insert(
                "message".into(),
                serde_json::Value::String(format!("浏览器扩展压缩包已保存到 {saved_path}")),
            );
        }
        Ok(Err(e)) => {
            mark_download_failed(
                obj,
                format!("保存浏览器扩展压缩包到 {} 失败：{e}", dest.display()),
            );
        }
        Err(e) => {
            mark_download_failed(obj, format!("保存浏览器扩展压缩包任务异常：{e}"));
        }
    }
    res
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
    spawn_invoke_plugin_action_with_home(
        admin,
        local_host,
        zenpie_x::dirs::home_dir(),
        data_dir,
        tx,
        plugin_id,
        action_id,
        payload,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "测试辅助入口额外注入 home_dir；生产包装保持既有七参数调用约定"
)]
pub(super) fn spawn_invoke_plugin_action_with_home(
    admin: AdminClient,
    local_host: Option<Arc<LocalHost>>,
    home_dir: Option<PathBuf>,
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
                let res =
                    maybe_download_plugin_action_zip(&admin, home_dir.as_deref(), &data_dir, res)
                        .await;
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
