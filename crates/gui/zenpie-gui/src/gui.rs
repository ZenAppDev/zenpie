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

#[tauri::command]
fn ui_ready(
    window: tauri::WebviewWindow,
    actor: State<'_, Arc<AppActor>>,
    initial_page: State<'_, InitialPage>,
) -> UiSnapshot {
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
    actor.snapshot()
}

#[tauri::command]
fn get_snapshot(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.snapshot()
}

#[tauri::command]
fn restart_daemon(actor: State<'_, Arc<AppActor>>) {
    actor.restart_daemon();
}

#[tauri::command]
fn agent_turn(actor: State<'_, Arc<AppActor>>, plugin_id: String, on: bool) -> UiSnapshot {
    actor.agent_turn(&plugin_id, on)
}

#[tauri::command]
fn agent_choose_model(
    actor: State<'_, Arc<AppActor>>,
    plugin_id: String,
    model_id: String,
) -> UiSnapshot {
    actor.agent_choose_model(&plugin_id, &model_id)
}

#[tauri::command]
fn agent_set_effort(
    actor: State<'_, Arc<AppActor>>,
    plugin_id: String,
    effort: Option<String>,
) -> UiSnapshot {
    actor.agent_set_effort(&plugin_id, effort)
}

#[tauri::command]
fn agent_update_policy(
    actor: State<'_, Arc<AppActor>>,
    plugin_id: String,
    yolo_mode: Option<bool>,
    sync_models: Option<bool>,
    sync_mcp: Option<bool>,
    sync_skills: Option<bool>,
    sync_rules: Option<bool>,
) -> UiSnapshot {
    actor.agent_update_policy(
        &plugin_id,
        yolo_mode,
        sync_models,
        sync_mcp,
        sync_skills,
        sync_rules,
    )
}

#[tauri::command]
fn vendor_offer_models(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    id: String,
    models: Vec<String>,
    on: bool,
) -> UiSnapshot {
    actor.vendor_offer_models(plugin, id, models, on)
}

#[tauri::command]
async fn vendor_add_key(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    id: String,
    key: String,
) -> Result<UiSnapshot, String> {
    actor.vendor_add_key(plugin, id, key).await
}

#[tauri::command]
fn vendor_set_strategy(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    pool: String,
    strategy: String,
) -> UiSnapshot {
    actor.vendor_set_strategy(plugin, pool, strategy)
}

#[tauri::command]
async fn vendor_save_address(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    id: String,
    name: String,
    address: String,
    protocol: String,
) -> Result<UiSnapshot, String> {
    actor
        .vendor_save_address(plugin, id, name, address, protocol)
        .await
}

#[tauri::command]
async fn vendor_add_address(
    actor: State<'_, Arc<AppActor>>,
    template: String,
    name: String,
    address: String,
    protocol: String,
    key: String,
) -> Result<AddAddressResult, String> {
    let (at, snapshot) = actor
        .vendor_add_address(template, name, address, protocol, key)
        .await?;
    Ok(AddAddressResult {
        plugin: at.plugin,
        id: at.id,
        snapshot,
    })
}

#[tauri::command]
fn vendor_schedule_remove(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    id: String,
    key_id: Option<u64>,
    label: String,
) -> UiSnapshot {
    let at = VendorId { plugin, id };
    let target = match key_id {
        Some(key) => Target::Key(at, key),
        None => Target::Vendor(at),
    };
    actor.schedule_remove(target, label)
}

#[tauri::command]
async fn vendor_auth_start(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    provider: String,
    method: String,
) -> Result<UiAuthStart, String> {
    actor.vendor_auth_start(plugin, provider, method).await
}

#[tauri::command]
fn vendor_auth_poll_loopback(actor: State<'_, Arc<AppActor>>, handle_id: String) -> UiLoopbackPoll {
    actor.vendor_auth_poll_loopback(handle_id)
}

#[tauri::command]
fn vendor_auth_cancel_loopback(actor: State<'_, Arc<AppActor>>, handle_id: Option<String>) {
    actor.vendor_auth_cancel_loopback(handle_id);
}

#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "Tauri IPC 命令参数由前端平铺字段直接反序列化"
)]
async fn vendor_auth_finish(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    provider: String,
    auth_id: String,
    input: String,
    label: String,
    host_code_verifier: Option<String>,
    redirect_origin: Option<String>,
) -> Result<UiAuthFinishResult, String> {
    actor
        .vendor_auth_finish(VendorAuthFinishArgs {
            plugin,
            provider,
            auth_id,
            input,
            label,
            host_code_verifier,
            redirect_origin,
        })
        .await
}

#[tauri::command]
async fn vendor_auth_finish_local_import(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    provider: String,
    auth_id: String,
    session_id: String,
    source_id: String,
    label: String,
) -> Result<UiAuthFinishResult, String> {
    actor
        .vendor_auth_finish_local_import(plugin, provider, auth_id, session_id, source_id, label)
        .await
}

#[tauri::command]
async fn vendor_auth_grant_and_finish(
    actor: State<'_, Arc<AppActor>>,
    grant_token: String,
) -> Result<UiAuthFinishResult, String> {
    actor.vendor_auth_grant_and_finish(grant_token).await
}

#[tauri::command]
async fn vendor_load_settings(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
) -> Result<UiPluginSettings, String> {
    actor.vendor_load_settings(plugin).await
}

#[tauri::command]
async fn vendor_save_settings(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    provider: Option<String>,
    module: String,
    values: BTreeMap<String, serde_json::Value>,
    granted_hosts: Option<Vec<String>>,
) -> Result<UiSnapshot, String> {
    actor
        .vendor_save_settings(plugin, provider, module, values, granted_hosts)
        .await
}

#[tauri::command]
async fn vendor_test_connection(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
) -> Result<UiTestConnectionResult, String> {
    actor.vendor_test_connection(plugin).await
}

#[tauri::command]
fn ext_schedule_remove(
    actor: State<'_, Arc<AppActor>>,
    key: String,
    label: String,
) -> Result<UiSnapshot, String> {
    let at = ExtId::parse(&key).ok_or_else(|| host_t(HostKey::ErrorToolNotFound).to_string())?;
    Ok(actor.schedule_remove(Target::Extension(at), label))
}

#[tauri::command]
fn kit_schedule_remove(actor: State<'_, Arc<AppActor>>, id: String, label: String) -> UiSnapshot {
    actor.schedule_remove(Target::Kit(id), label)
}

#[tauri::command]
fn kit_save(actor: State<'_, Arc<AppActor>>, kit: Kit) -> UiSnapshot {
    actor.kit_save(kit)
}

#[tauri::command]
fn ext_give(
    actor: State<'_, Arc<AppActor>>,
    keys: Vec<String>,
    plugin_id: String,
    on: bool,
) -> UiSnapshot {
    actor.ext_give(&keys, &plugin_id, on)
}

#[tauri::command]
fn ext_set_lazy(actor: State<'_, Arc<AppActor>>, key: String, lazy: bool) -> UiSnapshot {
    actor.ext_set_lazy(&key, lazy)
}

#[tauri::command]
fn mcp_try(actor: State<'_, Arc<AppActor>>, id: String) -> UiSnapshot {
    actor.mcp_try(&id)
}

#[tauri::command]
async fn mcp_oauth_start(
    actor: State<'_, Arc<AppActor>>,
    server_id: String,
    grant_plugin_id: Option<String>,
    grant_hosts: Option<Vec<String>>,
) -> Result<UiMcpOAuthStart, String> {
    actor
        .mcp_oauth_start(server_id, grant_plugin_id, grant_hosts)
        .await
}

#[tauri::command]
async fn mcp_oauth_finish(
    actor: State<'_, Arc<AppActor>>,
    server_id: String,
    auth_id: String,
    callback_url: String,
    grant_plugin_id: Option<String>,
    grant_hosts: Option<Vec<String>>,
) -> Result<UiMcpOAuthFinish, String> {
    actor
        .mcp_oauth_finish(
            server_id,
            auth_id,
            callback_url,
            grant_plugin_id,
            grant_hosts,
        )
        .await
}

#[tauri::command]
async fn mcp_oauth_logout(
    actor: State<'_, Arc<AppActor>>,
    server_id: String,
) -> Result<UiSnapshot, String> {
    actor.mcp_oauth_logout(server_id).await
}

#[tauri::command]
fn rules_save(actor: State<'_, Arc<AppActor>>, content: String) -> UiSnapshot {
    actor.rules_save(content)
}

#[tauri::command]
async fn ext_look(
    actor: State<'_, Arc<AppActor>>,
    text: String,
    paths: Vec<PathBuf>,
) -> Result<UiLook, String> {
    actor.ext_look(&text, paths).await
}

#[tauri::command]
async fn ext_warnings(
    actor: State<'_, Arc<AppActor>>,
) -> Result<BTreeMap<usize, Vec<String>>, String> {
    Ok(actor.ext_warnings().await)
}

#[tauri::command]
async fn ext_notes(actor: State<'_, Arc<AppActor>>) -> Result<BTreeMap<usize, String>, String> {
    Ok(actor.ext_notes().await)
}

#[tauri::command]
async fn skill_text(actor: State<'_, Arc<AppActor>>, id: String) -> Result<Option<String>, String> {
    Ok(actor.skill_text(&id).await)
}

#[tauri::command]
async fn agent_changes(
    actor: State<'_, Arc<AppActor>>,
    plugin_id: String,
) -> Result<Vec<UiFileChange>, String> {
    actor.agent_changes(&plugin_id).await
}

/// Let the operator choose files or folders. Empty when they chose none.
#[tauri::command]
async fn pick(window: tauri::WebviewWindow, folders: bool) -> Vec<PathBuf> {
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
    chosen
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .collect()
}

#[tauri::command]
async fn ext_add(
    actor: State<'_, Arc<AppActor>>,
    wanted: Vec<Wanted>,
    sure: bool,
) -> Result<UiAdded, String> {
    actor.ext_add(wanted, sure).await
}

#[tauri::command]
fn undo_remove(actor: State<'_, Arc<AppActor>>, token: String) -> UiSnapshot {
    actor.undo_remove(&token)
}

#[tauri::command]
fn plugin_sync_index(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.plugin_sync_index()
}

#[tauri::command]
fn plugin_look_into(actor: State<'_, Arc<AppActor>>, id: String) -> UiSnapshot {
    actor.plugin_look_into(&id)
}

#[tauri::command]
fn plugin_confirm_install(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.plugin_confirm_install()
}

#[tauri::command]
fn plugin_clear_getting(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.plugin_clear_getting()
}

#[tauri::command]
fn clear_error(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.clear_error()
}

#[tauri::command]
fn clear_notice(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.clear_notice()
}

#[tauri::command]
fn usage_load(actor: State<'_, Arc<AppActor>>, range: String) -> UiSnapshot {
    actor.usage_load(range)
}

#[tauri::command]
fn usage_clear(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.usage_clear()
}

#[tauri::command]
fn router_save(
    actor: State<'_, Arc<AppActor>>,
    routes: Vec<UiRoute>,
    default_route: Option<String>,
) -> UiSnapshot {
    actor.router_save(routes, default_route)
}

#[tauri::command]
fn router_set_direct_models(
    actor: State<'_, Arc<AppActor>>,
    models: Vec<String>,
    enabled: bool,
) -> UiSnapshot {
    actor.router_set_direct_models(models, enabled)
}

#[tauri::command]
fn plugin_set_enabled(
    actor: State<'_, Arc<AppActor>>,
    id: String,
    host: String,
    enabled: bool,
) -> UiSnapshot {
    actor.plugin_set_enabled(id, &host, enabled)
}

#[tauri::command]
fn plugin_remove(actor: State<'_, Arc<AppActor>>, id: String, host: String) -> UiSnapshot {
    actor.plugin_remove(id, &host)
}

#[tauri::command]
fn plugin_apply_updates(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.plugin_apply_updates()
}

#[tauri::command]
fn network_load(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.network_load()
}

#[tauri::command]
fn network_save(
    actor: State<'_, Arc<AppActor>>,
    default_target: String,
    no_proxy: String,
    proxy_url: Option<String>,
) -> UiSnapshot {
    actor.network_save(default_target, no_proxy, proxy_url)
}

#[tauri::command]
fn vendor_refresh_models(
    actor: State<'_, Arc<AppActor>>,
    plugin: String,
    id: String,
) -> UiSnapshot {
    actor.vendor_refresh_models(plugin, id)
}

#[tauri::command]
fn network_test(
    actor: State<'_, Arc<AppActor>>,
    default_target: Option<String>,
    no_proxy: Option<String>,
    proxy_url: Option<String>,
) -> UiSnapshot {
    actor.network_test(default_target, no_proxy, proxy_url)
}

#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "Tauri command parameter names map directly to frontend IPC payload keys"
)]
fn prefs_save(
    actor: State<'_, Arc<AppActor>>,
    appearance_mode: Option<String>,
    locale: Option<String>,
    close_to_tray: Option<bool>,
    reduce_motion: Option<bool>,
    hide_accounts: Option<bool>,
    favorite_models: Option<Vec<String>>,
    hidden_agents: Option<Vec<String>>,
) -> UiSnapshot {
    actor.prefs_save(
        appearance_mode,
        locale,
        close_to_tray,
        reduce_motion,
        hide_accounts,
        favorite_models,
        hidden_agents,
    )
}

#[tauri::command]
fn set_autostart(actor: State<'_, Arc<AppActor>>, enabled: bool) -> UiSnapshot {
    actor.set_autostart(enabled)
}

#[tauri::command]
fn cli_install(actor: State<'_, Arc<AppActor>>, install: bool) -> UiSnapshot {
    actor.cli_install(install)
}

#[tauri::command]
fn workspace_select(actor: State<'_, Arc<AppActor>>, target: String) -> UiSnapshot {
    actor.workspace_select(&target)
}

#[tauri::command]
fn workspace_remove(actor: State<'_, Arc<AppActor>>, id: String) -> UiSnapshot {
    actor.workspace_remove(id)
}

#[tauri::command]
fn workspace_probe_remote(
    actor: State<'_, Arc<AppActor>>,
    input: Option<String>,
    admin_url: Option<String>,
    admin_key: Option<String>,
) -> Result<UiSnapshot, String> {
    actor.workspace_probe_remote(input, admin_url, admin_key)
}

#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "Tauri IPC 命令参数由前端平铺字段直接反序列化"
)]
fn workspace_connect_remote(
    actor: State<'_, Arc<AppActor>>,
    input: Option<String>,
    name: Option<String>,
    inference_url: Option<String>,
    admin_url: Option<String>,
    admin_key: Option<String>,
    api_key: Option<String>,
    switch_immediately: bool,
) -> Result<UiSnapshot, String> {
    actor.workspace_connect_remote(
        input,
        name,
        inference_url,
        admin_url,
        admin_key,
        api_key,
        switch_immediately,
    )
}

#[tauri::command]
fn ota_check(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.ota_check()
}

#[tauri::command]
fn ota_set_prefs(
    actor: State<'_, Arc<AppActor>>,
    channel: Option<String>,
    auto_check: Option<bool>,
    auto_download: Option<bool>,
    auto_apply: Option<bool>,
    auto_update_plugins: Option<bool>,
    auto_update_skills: Option<bool>,
) -> UiSnapshot {
    actor.ota_set_prefs(
        channel.as_deref(),
        auto_check,
        auto_download,
        auto_apply,
        auto_update_plugins,
        auto_update_skills,
    )
}

#[tauri::command]
fn ota_download(
    actor: State<'_, Arc<AppActor>>,
    target: Option<String>,
) -> Result<UiSnapshot, String> {
    actor.ota_download(target.as_deref())
}

#[tauri::command]
fn ota_apply(actor: State<'_, Arc<AppActor>>, target: Option<String>) -> UiSnapshot {
    actor.ota_apply(target.as_deref())
}

#[tauri::command]
fn install_local_gateway(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.install_local_gateway()
}

#[tauri::command]
fn skills_update_safe(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.skills_update_safe()
}

#[tauri::command]
fn recreate_windows_shortcuts(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.recreate_windows_shortcuts()
}

#[tauri::command]
fn sync_action(actor: State<'_, Arc<AppActor>>, action: String) -> UiSnapshot {
    actor.sync_action(&action)
}

#[tauri::command]
fn open_logs_dir(actor: State<'_, Arc<AppActor>>) {
    actor.open_logs_dir();
}

#[tauri::command]
fn clear_cache(actor: State<'_, Arc<AppActor>>) -> UiSnapshot {
    actor.clear_cache()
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

#[tauri::command]
fn close_window(window: tauri::WebviewWindow) {
    let _ = window.close();
}

#[tauri::command]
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
#[tauri::command]
fn verify_write_json(name: String, data: serde_json::Value) -> Result<(), String> {
    let path = safe_verify_file(&name)?;
    let bytes = serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

/// The next instruction of a scenario script: the first `drive-cmd.json` numbered above `after`.
#[cfg(debug_assertions)]
#[tauri::command]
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
#[tauri::command]
fn verify_exit(app: tauri::AppHandle, actor: State<'_, Arc<AppActor>>) -> Result<(), String> {
    let _ = verify_dir()?;
    actor.flush_pending_removals();
    app.exit(0);
    Ok(())
}

#[cfg(all(debug_assertions, target_os = "macos"))]
#[expect(
    unsafe_code,
    reason = "macOS 验证截图调用 WKWebView::takeSnapshotWithConfiguration 获取 GPU 合成后的真实 PNG，无需录屏权限"
)]
#[tauri::command]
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
#[tauri::command]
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

    macro_rules! register_handlers {
        ($($extra:path),* $(,)?) => {
            tauri::generate_handler![
                ui_ready,
                get_snapshot,
                restart_daemon,
                agent_turn,
                agent_choose_model,
                agent_set_effort,
                agent_update_policy,
                vendor_offer_models,
                vendor_add_key,
                vendor_set_strategy,
                vendor_save_address,
                vendor_add_address,
                vendor_schedule_remove,
                vendor_auth_start,
                vendor_auth_poll_loopback,
                vendor_auth_cancel_loopback,
                vendor_auth_finish,
                vendor_auth_finish_local_import,
                vendor_auth_grant_and_finish,
                vendor_load_settings,
                vendor_save_settings,
                vendor_test_connection,
                vendor_refresh_models,
                undo_remove,
                ext_give,
                ext_set_lazy,
                ext_look,
                ext_warnings,
                ext_notes,
                ext_add,
                skill_text,
                agent_changes,
                pick,
                ext_schedule_remove,
                mcp_try,
                mcp_oauth_start,
                mcp_oauth_finish,
                mcp_oauth_logout,
                rules_save,
                kit_save,
                kit_schedule_remove,
                plugin_sync_index,
                plugin_look_into,
                plugin_confirm_install,
                plugin_clear_getting,
                clear_error,
                clear_notice,
                usage_load,
                usage_clear,
                router_save,
                router_set_direct_models,
                plugin_set_enabled,
                plugin_remove,
                plugin_apply_updates,
                network_load,
                network_save,
                network_test,
                prefs_save,
                set_autostart,
                cli_install,
                workspace_select,
                workspace_remove,
                workspace_probe_remote,
                workspace_connect_remote,
                ota_check,
                ota_set_prefs,
                ota_download,
                ota_apply,
                install_local_gateway,
                skills_update_safe,
                recreate_windows_shortcuts,
                sync_action,
                open_logs_dir,
                clear_cache,
                close_window,
                open_external_url,
                $($extra),*
            ]
        };
    }

    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());

    #[cfg(target_os = "macos")]
    let builder = builder.menu(crate::native_menu::build_current);

    #[cfg(debug_assertions)]
    let builder = builder.invoke_handler(register_handlers!(
        verify_capture_png,
        verify_write_json,
        verify_next,
        verify_exit,
    ));
    #[cfg(not(debug_assertions))]
    let builder = builder.invoke_handler(register_handlers!());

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
    use super::{safe_verify_file, safe_verify_file_in};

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
