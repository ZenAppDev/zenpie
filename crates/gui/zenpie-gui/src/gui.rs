//! On-demand Tauri 2 main window host (C2 architecture: exits process on window close).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use zenpie_gui_model::i18n::{HostKey, host_f, host_t};

use crate::app_actor::{
    AppActor, UiAdded, UiAuthFinishResult, UiAuthStart, UiLook, UiLoopbackPoll, UiMcpOAuthFinish,
    UiMcpOAuthStart, UiPluginSettings, UiTestConnectionResult, VendorAuthFinishArgs, Wanted,
};
use crate::changes::UiFileChange;
use crate::live::{ExtId, Kit, Target, VendorId};
use crate::snapshot::{UiRoute, UiSnapshot};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddAddressResult {
    plugin: String,
    id: String,
    snapshot: UiSnapshot,
}

struct InitialPage(Mutex<Option<String>>);

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[inline(never)]
fn ok_json<T: Serialize>(value: &T) -> Result<tauri::ipc::InvokeResponseBody, String> {
    serde_json::to_string(value)
        .map(tauri::ipc::InvokeResponseBody::Json)
        .map_err(|e| e.to_string())
}

#[inline(never)]
fn ok_snapshot(snap: UiSnapshot) -> Result<tauri::ipc::InvokeResponseBody, String> {
    ok_json(&snap)
}

fn ok_unit() -> Result<tauri::ipc::InvokeResponseBody, String> {
    Ok(tauri::ipc::InvokeResponseBody::Json("null".into()))
}

fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("invalid string argument: {key}"))
}

fn arg_string(args: &serde_json::Value, key: &str) -> Result<String, String> {
    arg_str(args, key).map(str::to_owned)
}

fn arg_opt_string(args: &serde_json::Value, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("invalid string argument: {key}")),
    }
}

fn arg_bool(args: &serde_json::Value, key: &str) -> Result<bool, String> {
    args.get(key)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("invalid boolean argument: {key}"))
}

fn arg_opt_bool(args: &serde_json::Value, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("invalid boolean argument: {key}")),
    }
}

#[cfg(debug_assertions)]
fn arg_u64(args: &serde_json::Value, key: &str) -> Result<u64, String> {
    args.get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| format!("invalid integer argument: {key}"))
}

fn arg_opt_u64(args: &serde_json::Value, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("invalid integer argument: {key}")),
    }
}

fn arg_json<T: serde::de::DeserializeOwned>(
    args: &serde_json::Value,
    key: &str,
) -> Result<T, String> {
    let value = args
        .get(key)
        .ok_or_else(|| format!("missing argument: {key}"))?;
    serde_json::from_value(value.clone()).map_err(|e| e.to_string())
}

fn arg_strings(args: &serde_json::Value, key: &str) -> Result<Vec<String>, String> {
    arg_json(args, key)
}

fn arg_opt_strings(args: &serde_json::Value, key: &str) -> Result<Option<Vec<String>>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(_) => arg_json(args, key).map(Some),
    }
}

#[tauri::command]
async fn dispatch(
    window: tauri::WebviewWindow,
    actor: State<'_, Arc<AppActor>>,
    initial_page: State<'_, InitialPage>,
    cmd: String,
    args: Option<serde_json::Value>,
) -> Result<tauri::ipc::InvokeResponseBody, String> {
    let args = args.unwrap_or(serde_json::Value::Null);
    if let Some(res) = dispatch_sync(&window, &actor, &initial_page, &cmd, &args) {
        return res;
    }
    dispatch_async(window, Arc::clone(&actor), cmd, args).await
}

#[inline(never)]
fn dispatch_sync(
    window: &tauri::WebviewWindow,
    actor: &Arc<AppActor>,
    initial_page: &InitialPage,
    cmd: &str,
    args: &serde_json::Value,
) -> Option<Result<tauri::ipc::InvokeResponseBody, String>> {
    let outcome = (|| -> Result<Option<tauri::ipc::InvokeResponseBody>, String> {
        match cmd {
            "ui_ready" => {
                let no_focus = env_flag("ZENPIE_NO_FOCUS");
                let _ = window.show();
                if !no_focus {
                    let _ = window.set_focus();
                }
                if let Some(page) = initial_page.0.lock().ok().and_then(|mut slot| slot.take()) {
                    let _ = window
                        .app_handle()
                        .emit("zenpie:navigate", serde_json::json!({ "page": page }));
                }
                #[cfg(debug_assertions)]
                if let Ok(script_path) = std::env::var("ZENPIE_VERIFY_SCRIPT")
                    && !script_path.is_empty()
                    && let Ok(code) = std::fs::read_to_string(&script_path)
                {
                    let w = window.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        let _ = w.eval(&code);
                    });
                }
                ok_snapshot(actor.snapshot()).map(Some)
            }
            "get_snapshot" => ok_snapshot(actor.snapshot()).map(Some),
            "restart_daemon" => {
                actor.restart_daemon();
                ok_unit().map(Some)
            }
            "agent_turn" => {
                let plugin_id = arg_string(args, "pluginId")?;
                let on = arg_bool(args, "on")?;
                ok_snapshot(actor.agent_turn(&plugin_id, on)).map(Some)
            }
            "agent_choose_model" => {
                let plugin_id = arg_string(args, "pluginId")?;
                let model_id = arg_string(args, "modelId")?;
                ok_snapshot(actor.agent_choose_model(&plugin_id, &model_id)).map(Some)
            }
            "agent_set_effort" => {
                let plugin_id = arg_string(args, "pluginId")?;
                let effort = arg_opt_string(args, "effort")?;
                ok_snapshot(actor.agent_set_effort(&plugin_id, effort)).map(Some)
            }
            "agent_update_policy" => {
                let plugin_id = arg_string(args, "pluginId")?;
                let yolo_mode = arg_opt_bool(args, "yoloMode")?;
                let sync_models = arg_opt_bool(args, "syncModels")?;
                let sync_mcp = arg_opt_bool(args, "syncMcp")?;
                let sync_skills = arg_opt_bool(args, "syncSkills")?;
                let sync_rules = arg_opt_bool(args, "syncRules")?;
                ok_snapshot(actor.agent_update_policy(
                    &plugin_id,
                    yolo_mode,
                    sync_models,
                    sync_mcp,
                    sync_skills,
                    sync_rules,
                ))
                .map(Some)
            }
            "vendor_offer_models" => {
                let plugin = arg_string(args, "plugin")?;
                let id = arg_string(args, "id")?;
                let models = arg_strings(args, "models")?;
                let on = arg_bool(args, "on")?;
                ok_snapshot(actor.vendor_offer_models(plugin, id, models, on)).map(Some)
            }
            "vendor_set_strategy" => {
                let plugin = arg_string(args, "plugin")?;
                let pool = arg_string(args, "pool")?;
                let strategy = arg_string(args, "strategy")?;
                ok_snapshot(actor.vendor_set_strategy(plugin, pool, strategy)).map(Some)
            }
            "vendor_schedule_remove" => {
                let plugin = arg_string(args, "plugin")?;
                let id = arg_string(args, "id")?;
                let key_id = arg_opt_u64(args, "keyId")?;
                let label = arg_string(args, "label")?;
                let at = VendorId { plugin, id };
                let target = match key_id {
                    Some(key) => Target::Key(at, key),
                    None => Target::Vendor(at),
                };
                ok_snapshot(actor.schedule_remove(target, label)).map(Some)
            }
            "vendor_auth_poll_loopback" => {
                let handle_id = arg_string(args, "handleId")?;
                let poll: UiLoopbackPoll = actor.vendor_auth_poll_loopback(handle_id);
                ok_json(&poll).map(Some)
            }
            "vendor_auth_cancel_loopback" => {
                let handle_id = arg_opt_string(args, "handleId")?;
                actor.vendor_auth_cancel_loopback(handle_id);
                ok_unit().map(Some)
            }
            "ext_schedule_remove" => {
                let key = arg_string(args, "key")?;
                let label = arg_string(args, "label")?;
                let at = ExtId::parse(&key)
                    .ok_or_else(|| host_t(HostKey::ErrorToolNotFound).to_string())?;
                ok_snapshot(actor.schedule_remove(Target::Extension(at), label)).map(Some)
            }
            "kit_schedule_remove" => {
                let id = arg_string(args, "id")?;
                let label = arg_string(args, "label")?;
                ok_snapshot(actor.schedule_remove(Target::Kit(id), label)).map(Some)
            }
            "kit_save" => {
                let kit: Kit = arg_json(args, "kit")?;
                ok_snapshot(actor.kit_save(kit)).map(Some)
            }
            "ext_give" => {
                let keys = arg_strings(args, "keys")?;
                let plugin_id = arg_string(args, "pluginId")?;
                let on = arg_bool(args, "on")?;
                ok_snapshot(actor.ext_give(&keys, &plugin_id, on)).map(Some)
            }
            "ext_set_lazy" => {
                let key = arg_string(args, "key")?;
                let lazy = arg_bool(args, "lazy")?;
                ok_snapshot(actor.ext_set_lazy(&key, lazy)).map(Some)
            }
            "mcp_try" => {
                let id = arg_string(args, "id")?;
                ok_snapshot(actor.mcp_try(&id)).map(Some)
            }
            "rules_save" => {
                let content = arg_string(args, "content")?;
                ok_snapshot(actor.rules_save(content)).map(Some)
            }
            "undo_remove" => {
                let token = arg_string(args, "token")?;
                ok_snapshot(actor.undo_remove(&token)).map(Some)
            }
            "plugin_sync_index" => ok_snapshot(actor.plugin_sync_index()).map(Some),
            "plugin_look_into" => {
                let id = arg_string(args, "id")?;
                ok_snapshot(actor.plugin_look_into(&id)).map(Some)
            }
            "plugin_confirm_install" => ok_snapshot(actor.plugin_confirm_install()).map(Some),
            "plugin_clear_getting" => ok_snapshot(actor.plugin_clear_getting()).map(Some),
            "clear_error" => ok_snapshot(actor.clear_error()).map(Some),
            "clear_notice" => ok_snapshot(actor.clear_notice()).map(Some),
            "usage_load" => {
                let range = arg_string(args, "range")?;
                ok_snapshot(actor.usage_load(range)).map(Some)
            }
            "usage_clear" => ok_snapshot(actor.usage_clear()).map(Some),
            "router_save" => {
                let routes: Vec<UiRoute> = arg_json(args, "routes")?;
                let default_route = arg_opt_string(args, "defaultRoute")?;
                ok_snapshot(actor.router_save(routes, default_route)).map(Some)
            }
            "router_set_direct_models" => {
                let models = arg_strings(args, "models")?;
                let enabled = arg_bool(args, "enabled")?;
                ok_snapshot(actor.router_set_direct_models(models, enabled)).map(Some)
            }
            "plugin_set_enabled" => {
                let id = arg_string(args, "id")?;
                let host = arg_string(args, "host")?;
                let enabled = arg_bool(args, "enabled")?;
                ok_snapshot(actor.plugin_set_enabled(id, &host, enabled)).map(Some)
            }
            "plugin_remove" => {
                let id = arg_string(args, "id")?;
                let host = arg_string(args, "host")?;
                ok_snapshot(actor.plugin_remove(id, &host)).map(Some)
            }
            "plugin_apply_updates" => ok_snapshot(actor.plugin_apply_updates()).map(Some),
            "network_load" => ok_snapshot(actor.network_load()).map(Some),
            "network_save" => {
                let default_target = arg_string(args, "defaultTarget")?;
                let no_proxy = arg_string(args, "noProxy")?;
                let proxy_url = arg_opt_string(args, "proxyUrl")?;
                ok_snapshot(actor.network_save(default_target, no_proxy, proxy_url)).map(Some)
            }
            "vendor_refresh_models" => {
                let plugin = arg_string(args, "plugin")?;
                let id = arg_string(args, "id")?;
                ok_snapshot(actor.vendor_refresh_models(plugin, id)).map(Some)
            }
            "network_test" => {
                let default_target = arg_opt_string(args, "defaultTarget")?;
                let no_proxy = arg_opt_string(args, "noProxy")?;
                let proxy_url = arg_opt_string(args, "proxyUrl")?;
                ok_snapshot(actor.network_test(default_target, no_proxy, proxy_url)).map(Some)
            }
            "prefs_save" => {
                let appearance_mode = arg_opt_string(args, "appearanceMode")?;
                let locale = arg_opt_string(args, "locale")?;
                let close_to_tray = arg_opt_bool(args, "closeToTray")?;
                let reduce_motion = arg_opt_bool(args, "reduceMotion")?;
                let hide_accounts = arg_opt_bool(args, "hideAccounts")?;
                let favorite_models = arg_opt_strings(args, "favoriteModels")?;
                let hidden_agents = arg_opt_strings(args, "hiddenAgents")?;
                ok_snapshot(actor.prefs_save(
                    appearance_mode,
                    locale,
                    close_to_tray,
                    reduce_motion,
                    hide_accounts,
                    favorite_models,
                    hidden_agents,
                ))
                .map(Some)
            }
            "set_autostart" => {
                let enabled = arg_bool(args, "enabled")?;
                ok_snapshot(actor.set_autostart(enabled)).map(Some)
            }
            "cli_install" => {
                let install = arg_bool(args, "install")?;
                ok_snapshot(actor.cli_install(install)).map(Some)
            }
            "workspace_select" => {
                let target = arg_string(args, "target")?;
                ok_snapshot(actor.workspace_select(&target)).map(Some)
            }
            "workspace_remove" => {
                let id = arg_string(args, "id")?;
                ok_snapshot(actor.workspace_remove(id)).map(Some)
            }
            "workspace_probe_remote" => {
                let input = arg_opt_string(args, "input")?;
                let admin_url = arg_opt_string(args, "adminUrl")?;
                let admin_key = arg_opt_string(args, "adminKey")?;
                let snapshot = actor.workspace_probe_remote(input, admin_url, admin_key)?;
                ok_snapshot(snapshot).map(Some)
            }
            "workspace_connect_remote" => {
                let input = arg_opt_string(args, "input")?;
                let name = arg_opt_string(args, "name")?;
                let inference_url = arg_opt_string(args, "inferenceUrl")?;
                let admin_url = arg_opt_string(args, "adminUrl")?;
                let admin_key = arg_opt_string(args, "adminKey")?;
                let api_key = arg_opt_string(args, "apiKey")?;
                let switch_immediately = arg_bool(args, "switchImmediately")?;
                let snapshot = actor.workspace_connect_remote(
                    input,
                    name,
                    inference_url,
                    admin_url,
                    admin_key,
                    api_key,
                    switch_immediately,
                )?;
                ok_snapshot(snapshot).map(Some)
            }
            "ota_check" => ok_snapshot(actor.ota_check()).map(Some),
            "ota_set_prefs" => {
                let channel = arg_opt_string(args, "channel")?;
                let auto_check = arg_opt_bool(args, "autoCheck")?;
                let auto_download = arg_opt_bool(args, "autoDownload")?;
                let auto_apply = arg_opt_bool(args, "autoApply")?;
                let auto_update_plugins = arg_opt_bool(args, "autoUpdatePlugins")?;
                let auto_update_skills = arg_opt_bool(args, "autoUpdateSkills")?;
                ok_snapshot(actor.ota_set_prefs(
                    channel.as_deref(),
                    auto_check,
                    auto_download,
                    auto_apply,
                    auto_update_plugins,
                    auto_update_skills,
                ))
                .map(Some)
            }
            "ota_download" => {
                let target = arg_opt_string(args, "target")?;
                let snapshot = actor.ota_download(target.as_deref())?;
                ok_snapshot(snapshot).map(Some)
            }
            "ota_apply" => {
                let target = arg_opt_string(args, "target")?;
                ok_snapshot(actor.ota_apply(target.as_deref())).map(Some)
            }
            "install_local_gateway" => ok_snapshot(actor.install_local_gateway()).map(Some),
            "skills_update_safe" => ok_snapshot(actor.skills_update_safe()).map(Some),
            "recreate_windows_shortcuts" => {
                ok_snapshot(actor.recreate_windows_shortcuts()).map(Some)
            }
            "sync_action" => {
                let action = arg_string(args, "action")?;
                ok_snapshot(actor.sync_action(&action)).map(Some)
            }
            "open_logs_dir" => {
                actor.open_logs_dir();
                ok_unit().map(Some)
            }
            "clear_cache" => ok_snapshot(actor.clear_cache()).map(Some),
            "close_window" => {
                let _ = window.close();
                ok_unit().map(Some)
            }
            "open_external_url" => {
                let url = arg_string(args, "url")?;
                open_external_url(url).and_then(|_| ok_unit()).map(Some)
            }
            #[cfg(debug_assertions)]
            "verify_write_json" => {
                let name = arg_string(args, "name")?;
                let data = arg_json(args, "data")?;
                verify_write_json(name, data)
                    .and_then(|_| ok_unit())
                    .map(Some)
            }
            #[cfg(debug_assertions)]
            "verify_set_size" => {
                let _ = verify_dir()?;
                let width = arg_u64(args, "width")?;
                let height = arg_u64(args, "height")?;
                let (w, h) = validate_verify_size(width, height)?;
                window
                    .set_size(tauri::LogicalSize::new(w, h))
                    .map_err(|e| e.to_string())?;
                ok_unit().map(Some)
            }
            _ => Ok(None),
        }
    })();
    match outcome {
        Ok(body) => body.map(Ok),
        Err(err) => Some(Err(err)),
    }
}

fn arg_assistants_request(args: &serde_json::Value) -> Result<serde_json::Value, String> {
    match args.get("request") {
        Some(value) if value.is_object() => Ok(value.clone()),
        _ => Err("invalidRequest".to_string()),
    }
}

#[inline(never)]
async fn dispatch_async(
    window: tauri::WebviewWindow,
    actor: Arc<AppActor>,
    cmd: String,
    args: serde_json::Value,
) -> Result<tauri::ipc::InvokeResponseBody, String> {
    match cmd.as_str() {
        "assistants" => {
            let request = arg_assistants_request(&args)?;
            let data = actor.assistants(request).await?;
            ok_json(&data)
        }
        "vendor_add_key" => {
            let plugin = arg_string(&args, "plugin")?;
            let id = arg_string(&args, "id")?;
            let key = arg_string(&args, "key")?;
            actor
                .vendor_add_key(plugin, id, key)
                .await
                .and_then(ok_snapshot)
        }
        "vendor_save_address" => {
            let plugin = arg_string(&args, "plugin")?;
            let id = arg_string(&args, "id")?;
            let name = arg_string(&args, "name")?;
            let address = arg_string(&args, "address")?;
            let protocol = arg_string(&args, "protocol")?;
            actor
                .vendor_save_address(plugin, id, name, address, protocol)
                .await
                .and_then(ok_snapshot)
        }
        "vendor_add_address" => {
            let template = arg_string(&args, "template")?;
            let name = arg_string(&args, "name")?;
            let address = arg_string(&args, "address")?;
            let protocol = arg_string(&args, "protocol")?;
            let key = arg_string(&args, "key")?;
            let (at, snapshot) = actor
                .vendor_add_address(template, name, address, protocol, key)
                .await?;
            ok_json(&AddAddressResult {
                plugin: at.plugin,
                id: at.id,
                snapshot,
            })
        }
        "vendor_auth_start" => {
            let plugin = arg_string(&args, "plugin")?;
            let provider = arg_string(&args, "provider")?;
            let method = arg_string(&args, "method")?;
            let start: UiAuthStart = actor.vendor_auth_start(plugin, provider, method).await?;
            ok_json(&start)
        }
        "vendor_auth_finish" => {
            let plugin = arg_string(&args, "plugin")?;
            let provider = arg_string(&args, "provider")?;
            let auth_id = arg_string(&args, "authId")?;
            let input = arg_string(&args, "input")?;
            let label = arg_string(&args, "label")?;
            let host_code_verifier = arg_opt_string(&args, "hostCodeVerifier")?;
            let redirect_origin = arg_opt_string(&args, "redirectOrigin")?;
            let result: UiAuthFinishResult = actor
                .vendor_auth_finish(VendorAuthFinishArgs {
                    plugin,
                    provider,
                    auth_id,
                    input,
                    label,
                    host_code_verifier,
                    redirect_origin,
                })
                .await?;
            ok_json(&result)
        }
        "vendor_auth_finish_local_import" => {
            let plugin = arg_string(&args, "plugin")?;
            let provider = arg_string(&args, "provider")?;
            let auth_id = arg_string(&args, "authId")?;
            let session_id = arg_string(&args, "sessionId")?;
            let source_id = arg_string(&args, "sourceId")?;
            let label = arg_string(&args, "label")?;
            let result: UiAuthFinishResult = actor
                .vendor_auth_finish_local_import(
                    plugin, provider, auth_id, session_id, source_id, label,
                )
                .await?;
            ok_json(&result)
        }
        "vendor_auth_grant_and_finish" => {
            let grant_token = arg_string(&args, "grantToken")?;
            let result: UiAuthFinishResult =
                actor.vendor_auth_grant_and_finish(grant_token).await?;
            ok_json(&result)
        }
        "vendor_load_settings" => {
            let plugin = arg_string(&args, "plugin")?;
            let settings: UiPluginSettings = actor.vendor_load_settings(plugin).await?;
            ok_json(&settings)
        }
        "vendor_save_settings" => {
            let plugin = arg_string(&args, "plugin")?;
            let provider = arg_opt_string(&args, "provider")?;
            let module = arg_string(&args, "module")?;
            let values: BTreeMap<String, serde_json::Value> = arg_json(&args, "values")?;
            let granted_hosts = arg_opt_strings(&args, "grantedHosts")?;
            actor
                .vendor_save_settings(plugin, provider, module, values, granted_hosts)
                .await
                .and_then(ok_snapshot)
        }
        "vendor_test_connection" => {
            let plugin = arg_string(&args, "plugin")?;
            let result: UiTestConnectionResult = actor.vendor_test_connection(plugin).await?;
            ok_json(&result)
        }
        "mcp_oauth_start" => {
            let server_id = arg_string(&args, "serverId")?;
            let grant_plugin_id = arg_opt_string(&args, "grantPluginId")?;
            let grant_hosts = arg_opt_strings(&args, "grantHosts")?;
            let start: UiMcpOAuthStart = actor
                .mcp_oauth_start(server_id, grant_plugin_id, grant_hosts)
                .await?;
            ok_json(&start)
        }
        "mcp_oauth_finish" => {
            let server_id = arg_string(&args, "serverId")?;
            let auth_id = arg_string(&args, "authId")?;
            let callback_url = arg_string(&args, "callbackUrl")?;
            let grant_plugin_id = arg_opt_string(&args, "grantPluginId")?;
            let grant_hosts = arg_opt_strings(&args, "grantHosts")?;
            let finish: UiMcpOAuthFinish = actor
                .mcp_oauth_finish(
                    server_id,
                    auth_id,
                    callback_url,
                    grant_plugin_id,
                    grant_hosts,
                )
                .await?;
            ok_json(&finish)
        }
        "mcp_oauth_logout" => {
            let server_id = arg_string(&args, "serverId")?;
            actor
                .mcp_oauth_logout(server_id)
                .await
                .and_then(ok_snapshot)
        }
        "ext_look" => {
            let text = arg_string(&args, "text")?;
            let paths: Vec<PathBuf> = arg_json(&args, "paths")?;
            let look: UiLook = actor.ext_look(&text, paths).await?;
            ok_json(&look)
        }
        "ext_warnings" => {
            let warnings = actor.ext_warnings().await;
            ok_json(&warnings)
        }
        "ext_notes" => {
            let notes = actor.ext_notes().await;
            ok_json(&notes)
        }
        "skill_text" => {
            let id = arg_string(&args, "id")?;
            let text = actor.skill_text(&id).await;
            ok_json(&text)
        }
        "agent_changes" => {
            let plugin_id = arg_string(&args, "pluginId")?;
            let changes: Vec<UiFileChange> = actor.agent_changes(&plugin_id).await?;
            ok_json(&changes)
        }
        "pick" => {
            let folders = arg_bool(&args, "folders")?;
            let (reply, answer) = tokio::sync::oneshot::channel();
            let dialog = window.dialog().file().set_parent(&window);
            let done = move |chosen: Option<Vec<tauri_plugin_dialog::FilePath>>| {
                let _ = reply.send(chosen);
            };
            if folders {
                dialog.pick_folders(done);
            } else {
                dialog.pick_files(done);
            }
            let chosen = answer.await.ok().flatten().unwrap_or_default();
            let paths: Vec<PathBuf> = chosen
                .into_iter()
                .filter_map(|p| p.into_path().ok())
                .collect();
            ok_json(&paths)
        }
        "ext_add" => {
            let wanted: Vec<Wanted> = arg_json(&args, "wanted")?;
            let sure = arg_bool(&args, "sure")?;
            let added: UiAdded = actor.ext_add(wanted, sure).await?;
            ok_json(&added)
        }
        #[cfg(debug_assertions)]
        "verify_next" => {
            let after = arg_u64(&args, "after")?;
            let command = verify_next(after).await?;
            ok_json(&command)
        }
        #[cfg(debug_assertions)]
        "verify_capture_png" => {
            let name = arg_string(&args, "name")?;
            let path = verify_capture_png(window, name).await?;
            ok_json(&path)
        }
        #[cfg(debug_assertions)]
        "verify_exit" => {
            let _ = verify_dir()?;
            actor
                .flush_pending_removals_async(Duration::from_secs(3))
                .await;
            window.app_handle().exit(0);
            ok_unit()
        }
        _ => Err(format!("unknown command: {cmd}")),
    }
}

fn validate_external_url(url: &str) -> Result<String, String> {
    if url.is_empty()
        || url.bytes().any(|b| b.is_ascii_control())
        || url.chars().any(char::is_whitespace)
    {
        return Err(host_t(HostKey::ErrorUrlControlChars).into());
    }
    let parsed =
        tauri::Url::parse(url).map_err(|_| host_t(HostKey::ErrorInvalidUrl).to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(host_t(HostKey::ErrorOnlyHttpHttps).into());
    }
    Ok(parsed.into())
}

#[cfg(target_os = "windows")]
#[expect(
    unsafe_code,
    reason = "Windows 直接调用 ShellExecuteW 打开 http/https 链接，避免经由 cmd.exe 解析元字符导致命令注入"
)]
fn open_url_windows(url: &str) -> Result<(), String> {
    use std::ffi::c_void;

    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> *mut c_void;
    }

    let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `op` and `target` are NUL-terminated UTF-16 buffers valid for the duration of this call;
    // null hwnd/lpParameters/lpDirectory are explicitly permitted by ShellExecuteW.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if rc.addr() <= 32 {
        let detail = format!("ShellExecuteW {}", rc.addr());
        return Err(host_f(HostKey::ErrorOpenUrlFailed, &[("detail", &detail)]));
    }
    Ok(())
}

fn open_external_url(url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(&validated)
            .status()
            .map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::ErrorOpenUrlFailed, &[("detail", &detail)])
            })?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open")
            .arg(&validated)
            .status()
            .map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::ErrorOpenUrlFailed, &[("detail", &detail)])
            })?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        open_url_windows(&validated)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = validated;
        Err(host_t(HostKey::ErrorOpenUrlUnsupported).into())
    }
}

#[cfg(debug_assertions)]
fn verify_dir() -> Result<std::path::PathBuf, String> {
    let dir = std::env::var("ZENPIE_VERIFY_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "verify mode disabled".to_string())?;
    Ok(std::path::PathBuf::from(dir))
}

#[cfg(debug_assertions)]
fn safe_verify_file_in(dir: &std::path::Path, name: &str) -> Result<std::path::PathBuf, String> {
    if name.is_empty()
        || name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        return Err("invalid verify filename".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    Ok(dir.join(name))
}

#[cfg(debug_assertions)]
fn safe_verify_file(name: &str) -> Result<std::path::PathBuf, String> {
    if name.is_empty()
        || name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        return Err("invalid verify filename".into());
    }
    let dir = verify_dir()?;
    safe_verify_file_in(&dir, name)
}

#[cfg(debug_assertions)]
fn validate_verify_size(width: u64, height: u64) -> Result<(f64, f64), String> {
    let w = u16::try_from(width)
        .ok()
        .filter(|w| (860..=4096).contains(w))
        .ok_or_else(|| format!("invalid verify window width: {width}"))?;
    let h = u16::try_from(height)
        .ok()
        .filter(|h| (520..=4096).contains(h))
        .ok_or_else(|| format!("invalid verify window height: {height}"))?;
    Ok((f64::from(w), f64::from(h)))
}

#[cfg(debug_assertions)]
fn verify_write_json(name: String, data: serde_json::Value) -> Result<(), String> {
    let path = safe_verify_file(&name)?;
    let bytes = serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

/// The next instruction of a scenario script: the first `drive-cmd.json` numbered above `after`.
#[cfg(debug_assertions)]
async fn verify_next(after: u64) -> Result<serde_json::Value, String> {
    let path = safe_verify_file("drive-cmd.json")?;
    loop {
        let next = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .filter(|c| c["n"].as_u64().is_some_and(|n| n > after));
        if let Some(command) = next {
            return Ok(command);
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[cfg(debug_assertions)]
#[cfg(all(debug_assertions, target_os = "macos"))]
#[expect(
    unsafe_code,
    reason = "macOS 验证截图调用 WKWebView::takeSnapshotWithConfiguration 获取 GPU 合成后的真实 PNG，无需录屏权限"
)]
async fn verify_capture_png(window: tauri::WebviewWindow, name: String) -> Result<String, String> {
    use block2::RcBlock;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError};
    use objc2_web_kit::WKWebView;
    use std::sync::Mutex;

    let path = safe_verify_file(&name)?;
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));

    window
        .with_webview(move |webview| {
            let wk = unsafe { &*(webview.inner().cast::<WKWebView>()) };
            let tx_cb = Arc::clone(&tx);
            let block = RcBlock::new(move |img: *mut NSImage, err: *mut NSError| {
                let res = if !err.is_null() {
                    let e = unsafe { &*err };
                    Err(format!("snapshot error: {e:?}"))
                } else if img.is_null() {
                    Err("snapshot returned null image".into())
                } else {
                    let image = unsafe { &*img };
                    let bytes = image
                        .TIFFRepresentation()
                        .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
                        .and_then(|rep| {
                            let props = NSDictionary::new();
                            unsafe {
                                rep.representationUsingType_properties(
                                    NSBitmapImageFileType::PNG,
                                    &props,
                                )
                            }
                        })
                        .map(|d| d.to_vec());
                    bytes.ok_or_else(|| "failed to encode PNG".to_string())
                };
                if let Ok(mut g) = tx_cb.lock()
                    && let Some(sender) = g.take()
                {
                    let _ = sender.send(res);
                }
            });
            unsafe { wk.takeSnapshotWithConfiguration_completionHandler(None, &block) };
        })
        .map_err(|e| e.to_string())?;

    let bytes = tokio::time::timeout(Duration::from_secs(10), rx)
        .await
        .map_err(|_| "snapshot timed out".to_string())?
        .map_err(|_| "snapshot channel closed".to_string())??;
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

#[cfg(all(debug_assertions, not(target_os = "macos")))]
async fn verify_capture_png(
    _window: tauri::WebviewWindow,
    _name: String,
) -> Result<String, String> {
    Err("verify_capture_png is only implemented on macOS".into())
}

pub fn run_window(options: crate::GuiStartOptions) {
    zenpie_gui_model::i18n::register_os_locale_detector(crate::locale::detect_os_locale_tag);
    if options.lang.is_some() {
        crate::locale::set_cli_lang_override(options.lang.as_deref());
    }
    let dirs = match options.home.as_deref() {
        Some(h) => zenpie_x::dirs::Dirs::under(h),
        None => zenpie_x::dirs::Dirs::resolve(None)
            .unwrap_or_else(|_| zenpie_x::dirs::Dirs::under(&std::env::temp_dir().join("zenpie"))),
    };
    let initial_pref = zenpie_gui_model::prefs::DesktopPrefs::load(&dirs.config)
        .0
        .locale;
    zenpie_gui_model::i18n::set_current_locale(crate::locale::resolve_active_locale(initial_pref));

    #[cfg(windows)]
    crate::host::win_shell::register_shortcut_backends();

    let is_verify = cfg!(debug_assertions) && crate::host::is_verify_or_screenshot_mode();

    let (gui_ipc_tx, mut gui_ipc_rx) = tokio::sync::mpsc::unbounded_channel();
    let _instance_guard = if !is_verify {
        let initial_req =
            if options.page.is_some() || options.agent.is_some() || options.trace.is_some() {
                crate::host::single_instance::GuiIpcRequest::open(
                    options.page.clone(),
                    options.agent.clone(),
                    options.trace.clone(),
                )
            } else {
                crate::host::single_instance::GuiIpcRequest::focus()
            };
        match crate::host::single_instance::acquire_gui_instance(
            &dirs.runtime,
            &gui_ipc_tx,
            &initial_req,
        ) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(error = %e, "单实例 IPC 绑定失败，继续启动主窗口");
                None
            }
        }
    } else {
        None
    };

    let instance_release = _instance_guard
        .as_ref()
        .map(crate::host::single_instance::InstanceGuard::release_handle)
        .unwrap_or_default();

    if !is_verify {
        if let Ok(exe) = std::env::current_exe()
            && matches!(
                zenpie_gui_model::updater::DesktopUpdater::startup_reconcile(
                    &dirs,
                    &exe,
                    env!("CARGO_PKG_VERSION"),
                    false,
                ),
                zenpie_x::ota::PendingUpdate::Armed(_)
            )
        {
            drop(_instance_guard);
            return;
        }
        crate::host::single_instance::align_running_tray_version(&dirs.runtime);
        crate::host::process_link::ensure_tray_running(&dirs.runtime, options.home.as_deref());
    }

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![dispatch]);

    #[cfg(target_os = "macos")]
    let builder = builder.menu(crate::native_menu::build_current);

    let home_opt = options.home.clone();
    let session_opts = options.session.clone();
    let theme_opt = options.theme.clone();
    let exit_after_opt = options.exit_after_ms;
    let initial_page = options.page.clone();

    let builder = builder.setup(move |app| {
        let actor = AppActor::spawn(
            app.handle().clone(),
            home_opt,
            session_opts,
            instance_release.clone(),
        );
        app.manage(Arc::clone(&actor));
        app.manage(InitialPage(Mutex::new(initial_page)));

        let no_focus = env_flag("ZENPIE_NO_FOCUS");
        let is_dark = theme_opt
            .as_deref()
            .and_then(crate::parse_theme_override)
            .or_else(crate::theme_override_from_env)
            == Some("dark");

        let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
            .title("ZenPie")
            .inner_size(1200.0, 800.0)
            .min_inner_size(860.0, 520.0)
            .center()
            .visible(false)
            .focused(!no_focus)
            .incognito(is_verify)
            .background_color(if is_dark {
                tauri::window::Color(24, 26, 30, 255)
            } else {
                tauri::window::Color(255, 255, 255, 255)
            });

        // A locked screen hides the window, and WebKit would slow the timers of a scenario to a halt.
        let win = if is_verify {
            win.background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
        } else {
            win
        };

        #[cfg(target_os = "macos")]
        let win = win
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);

        #[cfg(target_os = "windows")]
        let win = win.decorations(false).shadow(true);

        let window = win.build()?;
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = window.hwnd() {
            crate::host::win_shell::apply_window_chrome(hwnd.0, is_dark);
        }
        let actor_on_close = Arc::clone(&actor);
        let app_handle = app.handle().clone();
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { .. } = event {
                actor_on_close.on_window_close();
                app_handle.exit(0);
            }
        });

        let ipc_handle = app.handle().clone();
        let ipc_window = window.clone();
        let ipc_actor = Arc::clone(&actor);
        let ipc_release = instance_release.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(cmd) = gui_ipc_rx.recv().await {
                match cmd {
                    crate::host::single_instance::GuiCommand::Focus => {
                        let _ = ipc_window.unminimize();
                        let _ = ipc_window.show();
                        let _ = ipc_window.set_focus();
                    }
                    crate::host::single_instance::GuiCommand::Open { page, agent, trace } => {
                        let _ = ipc_window.unminimize();
                        let _ = ipc_window.show();
                        let _ = ipc_window.set_focus();
                        let _ = ipc_handle.emit(
                            "zenpie:navigate",
                            serde_json::json!({ "page": page, "agent": agent, "trace": trace }),
                        );
                    }
                    crate::host::single_instance::GuiCommand::Quit
                    | crate::host::single_instance::GuiCommand::QuiesceForUpdate => {
                        ipc_release.release();
                        let _ = ipc_window.hide();
                        ipc_actor
                            .flush_pending_removals_async(Duration::from_millis(500))
                            .await;
                        ipc_handle.exit(0);
                        break;
                    }
                }
            }
        });

        if let Some(ms) = exit_after_opt.filter(|ms| *ms > 0).or_else(|| {
            std::env::var("ZENPIE_EXIT_AFTER_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|ms| *ms > 0)
        }) {
            let exit_handle = app.handle().clone();
            let exit_actor = Arc::clone(&actor);
            let exit_release = instance_release;
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                exit_release.release();
                exit_actor
                    .flush_pending_removals_async(Duration::from_secs(3))
                    .await;
                exit_handle.exit(0);
            });
        }

        Ok(())
    });

    let app = builder
        .build(tauri::generate_context!())
        .expect("failed to build ZenPie desktop window");
    app.run(|_, _| {});
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::{safe_verify_file, safe_verify_file_in, validate_verify_size};

    #[test]
    fn validate_verify_size_bounds_minimum_and_maximum() {
        assert_eq!(validate_verify_size(860, 520), Ok((860.0, 520.0)));
        assert_eq!(validate_verify_size(1024, 720), Ok((1024.0, 720.0)));
        assert_eq!(validate_verify_size(1200, 800), Ok((1200.0, 800.0)));
        for (w, h) in [(0, 520), (859, 520), (860, 519), (4097, 800), (1200, 4097)] {
            assert!(
                validate_verify_size(w, h).is_err(),
                "expected validate_verify_size({w}, {h}) to fail"
            );
        }
    }

    #[test]
    fn safe_verify_file_rejects_path_traversal_and_separators() {
        for bad in [
            "",
            ".",
            "..",
            "../secret.json",
            "sub/file.png",
            "sub\\file.png",
            "a..b.json",
            "file\0.json",
            "/etc/passwd",
        ] {
            assert!(
                safe_verify_file(bad).is_err(),
                "expected safe_verify_file to reject {bad:?}"
            );
        }

        let dir =
            std::env::temp_dir().join(format!("zenpie-verify-path-test-{}", std::process::id()));
        let ok = safe_verify_file_in(&dir, "shot-light.png").expect("valid basename allowed");
        assert_eq!(ok, dir.join("shot-light.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod external_url_tests {
    use super::validate_external_url;

    #[test]
    fn validate_external_url_rejects_control_whitespace_and_malformed_urls() {
        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://example.com/file",
            "https://",
            "http://",
            "https://[::1",
            "https://example.com/path with spaces",
            "https://example.com/a\r\ncalc.exe",
            "https://example.com/a\tcalc",
            "https://example.com/a\0b",
            " https://example.com",
            "https://example.com\n",
        ] {
            assert!(
                validate_external_url(bad).is_err(),
                "expected validate_external_url to reject {bad:?}"
            );
        }

        for good in [
            "https://example.com",
            "https://example.com/path?a=1&b=2#section",
            "http://127.0.0.1:8080/health",
        ] {
            assert!(
                validate_external_url(good).is_ok(),
                "expected validate_external_url to accept {good:?}"
            );
        }
    }

    #[test]
    fn arg_assistants_request_requires_json_object() {
        for bad in [
            serde_json::json!({}),
            serde_json::json!({"request": null}),
            serde_json::json!({"request": "status"}),
            serde_json::json!({"request": []}),
        ] {
            assert_eq!(
                super::arg_assistants_request(&bad),
                Err("invalidRequest".to_string()),
                "expected invalidRequest for {bad}"
            );
        }
        let ok = serde_json::json!({"request": {"action": "status"}});
        assert_eq!(
            super::arg_assistants_request(&ok),
            Ok(serde_json::json!({"action": "status"}))
        );
    }

    #[test]
    fn open_external_url_does_not_spawn_cmd_start() {
        let src = include_str!("gui.rs");
        let needle = concat!("Command::new(", "\"cmd\"", ")");
        assert!(
            !src.contains(needle),
            "gui.rs must not spawn cmd.exe to open external URLs"
        );
        assert!(
            src.contains("ShellExecuteW"),
            "gui.rs must invoke ShellExecuteW on Windows"
        );
    }
}
