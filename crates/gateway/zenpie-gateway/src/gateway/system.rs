use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use zenpie_api::{SystemInfoDto, paths};

use super::Shared;
use crate::gateway::Json;

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new().route(paths::SYSTEM_INFO, get(system_info))
}

async fn system_info(State(s): State<Arc<Shared>>) -> Json<SystemInfoDto> {
    Json(SystemInfoDto {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        headless: !s.local_host_enabled,
        local_host_enabled: s.local_host_enabled,
    })
}
