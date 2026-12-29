pub(crate) mod cli_install;

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use serde_json::{Value, json};
use zenpie_api::{CliInstallInfoDto, SetAutostartRequest, SystemInfoDto, paths};
use zenpie_x::autostart::AutostartConfig;

use super::Shared;
use super::admin::{AdminError, AdminResult};
use super::state::PeerLocality;
use crate::gateway::Json;

pub(crate) fn autostart_config_for_current_exe() -> AutostartConfig {
    let exe = std::env::current_exe().unwrap_or_default();
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        AutostartConfig::desktop(exe)
    } else {
        AutostartConfig::daemon(exe)
    }
}

pub(crate) fn build_system_info(s: &Shared) -> SystemInfoDto {
    let cfg = autostart_config_for_current_exe();
    let autostart = if s.local_host_enabled {
        zenpie_x::autostart::is_enabled(&cfg).unwrap_or(false)
    } else {
        false
    };
    let cli_install = if s.local_host_enabled {
        cli_install::inspect(&s.dirs)
    } else {
        CliInstallInfoDto::default()
    };
    SystemInfoDto {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        headless: !s.local_host_enabled,
        local_host_enabled: s.local_host_enabled,
        autostart,
        cli_install,
    }
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::SYSTEM_INFO, get(system_info))
        .route(paths::SYSTEM_AUTOSTART, put(set_autostart))
        .route(paths::SYSTEM_CLI_INSTALL, post(install_cli))
        .route(paths::SYSTEM_CLI_UNINSTALL, post(uninstall_cli))
        .route(paths::SYSTEM_LOGS_OPEN, post(open_logs_dir))
}

async fn system_info(State(s): State<Arc<Shared>>) -> Json<SystemInfoDto> {
    Json(build_system_info(&s))
}

async fn set_autostart(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SetAutostartRequest>,
) -> AdminResult<Value> {
    s.require_local_host(peer)?;
    let cfg = autostart_config_for_current_exe();
    let res = tokio::task::spawn_blocking(move || {
        if req.enabled {
            zenpie_x::autostart::enable(&cfg)
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else {
            zenpie_x::autostart::disable(&cfg).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?;
    res.map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "autostart_error", e))?;
    s.emit("system.changed", json!({"autostart": req.enabled}));
    Ok(Json(json!({"ok": true, "enabled": req.enabled})))
}

async fn install_cli(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
) -> AdminResult<CliInstallInfoDto> {
    s.require_local_host(peer)?;
    let dirs = s.dirs.clone();
    let info = tokio::task::spawn_blocking(move || cli_install::install(&dirs))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "cli_install_error", e))?;
    s.emit("system.changed", json!({"cli_install": true}));
    Ok(Json(info))
}

async fn uninstall_cli(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
) -> AdminResult<CliInstallInfoDto> {
    s.require_local_host(peer)?;
    let dirs = s.dirs.clone();
    let info = tokio::task::spawn_blocking(move || cli_install::uninstall(&dirs))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "cli_uninstall_error", e))?;
    s.emit("system.changed", json!({"cli_install": false}));
    Ok(Json(info))
}

async fn open_logs_dir(State(s): State<Arc<Shared>>, peer: PeerLocality) -> AdminResult<Value> {
    s.require_local_host(peer)?;
    let logs = s.dirs.logs.clone();
    let res = tokio::task::spawn_blocking(move || {
        let _ = std::fs::create_dir_all(&logs);
        zenpie_x::process::open_path_in_file_manager(&logs)
    })
    .await
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?;
    res.map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "open_dir_error",
            e.to_string(),
        )
    })?;
    Ok(Json(json!({"ok": true})))
}
