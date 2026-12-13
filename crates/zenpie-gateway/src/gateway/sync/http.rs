//! 管理面 `/api/v1/sync/*` Axum HTTP 路由处理器与错误码映射。

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use zenpie_api::{
    SyncConfigDto, SyncConfigUpdateResponse, SyncGatewaySnapshot, SyncImportResult,
    SyncPullRequest, SyncPullResult, SyncPushRequest, SyncPushResult, SyncResolveRequest,
    SyncStatus, SyncTestRequest, SyncTestResult, paths,
};
use zenpie_x::sync::{SyncConfig, SyncError};

use super::{
    export_gateway_snapshot, import_gateway_snapshot, plugin_transport, sync_fetch, sync_pull,
    sync_push, sync_resolve, sync_status, sync_test, update_sync_config,
};
use crate::gateway::Shared;
use crate::gateway::admin::AdminError;

/// 管理面 `/api/v1/sync/*` 路由表（挂在 `require_admin` 鉴权层下）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::SYNC_STATUS, get(api_status))
        .route(paths::SYNC_CONFIG, put(api_put_config))
        .route(paths::SYNC_TEST, post(api_test))
        .route(paths::SYNC_EXPORT, get(api_export))
        .route(paths::SYNC_IMPORT, post(api_import))
        .route(paths::SYNC_FETCH, post(api_fetch))
        .route(paths::SYNC_PULL, post(api_pull))
        .route(paths::SYNC_PUSH, post(api_push))
        .route(paths::SYNC_RESOLVE, post(api_resolve))
}

fn sync_err_to_admin(err: SyncError) -> AdminError {
    match err {
        SyncError::PluginNotInstalled => AdminError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "sync_plugin_not_installed",
            err.to_string(),
        ),
        SyncError::Busy => AdminError::new(StatusCode::CONFLICT, "sync_busy", err.to_string()),
        SyncError::NotConfigured => AdminError::new(
            StatusCode::BAD_REQUEST,
            "sync_not_configured",
            err.to_string(),
        ),
        SyncError::HasConflicts(_) => {
            AdminError::new(StatusCode::CONFLICT, "sync_conflicts", err.to_string())
        }
        SyncError::DecryptFailed(_) => AdminError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sync_decrypt_failed",
            err.to_string(),
        ),
        SyncError::UnmappedAbsolutePath(_) => AdminError::new(
            StatusCode::BAD_REQUEST,
            "unmapped_absolute_path",
            err.to_string(),
        ),
        SyncError::ExcludedPath(_) | SyncError::Invalid(_) => {
            AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", err.to_string())
        }
        SyncError::NonFastForward => {
            AdminError::new(StatusCode::CONFLICT, "non_fast_forward", err.to_string())
        }
        SyncError::RemoteTransport(_) | SyncError::Io(_) => {
            AdminError::new(StatusCode::BAD_GATEWAY, "sync_failed", err.to_string())
        }
        _ => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_failed",
            err.to_string(),
        ),
    }
}

async fn api_status(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_status(&s).await.map(Json).map_err(sync_err_to_admin)
}

async fn api_put_config(
    State(s): State<Arc<Shared>>,
    Json(mut req): Json<SyncConfigDto>,
) -> Result<Json<SyncConfigUpdateResponse>, AdminError> {
    let has_target = !req.remote_url.trim().is_empty()
        || !req.github_owner.trim().is_empty()
        || !req.github_repo.trim().is_empty();
    if has_target
        && let Some(backend) = plugin_transport::discover_sync_backend(&s).await
        && backend.normalize_target
    {
        let normalized = plugin_transport::normalize_target(
            &s,
            &backend,
            &req.github_owner,
            &req.github_repo,
            &req.remote_url,
            &req.branch,
        )
        .await
        .map_err(sync_err_to_admin)?;
        req.remote_url = normalized.slug;
        req.github_owner = normalized.owner;
        req.github_repo = normalized.repo;
        req.branch = normalized.branch;
    }
    update_sync_config(&s, req)
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_test(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncTestRequest>,
) -> Result<Json<SyncTestResult>, AdminError> {
    sync_test(&s, req)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[serde(default)]
    include_secrets: bool,
}

async fn api_export(
    State(s): State<Arc<Shared>>,
    Query(q): Query<ExportQuery>,
) -> Result<Json<SyncGatewaySnapshot>, AdminError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).map_err(sync_err_to_admin)?;
    export_gateway_snapshot(&s, &cfg, q.include_secrets)
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_import(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncGatewaySnapshot>,
) -> Result<Json<SyncImportResult>, AdminError> {
    import_gateway_snapshot(&s, &req)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_fetch(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_fetch(&s).await.map(Json).map_err(sync_err_to_admin)
}

async fn api_pull(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPullRequest>,
) -> Result<Json<SyncPullResult>, AdminError> {
    sync_pull(&s, req.apply)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_push(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPushRequest>,
) -> Result<Json<SyncPushResult>, AdminError> {
    sync_push(&s, req.message.as_deref())
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_resolve(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncResolveRequest>,
) -> Result<Json<SyncStatus>, AdminError> {
    sync_resolve(&s, &req.path, req.choice)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}
