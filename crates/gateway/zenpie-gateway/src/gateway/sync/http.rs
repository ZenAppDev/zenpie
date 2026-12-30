use std::sync::Arc;

use crate::gateway::Query;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use deser::Deserialize;
use zenpie_api::{
    SyncConfigDto, SyncConfigUpdateResponse, SyncGatewaySnapshot, SyncImportResult,
    SyncPullRequest, SyncPullResult, SyncPushRequest, SyncPushResult, SyncResolveRequest,
    SyncStatus, SyncTestRequest, SyncTestResult, paths,
};
use zenpie_x::sync::{SyncConfig, SyncError};

use super::{
    export_gateway_snapshot_with_pending, import_gateway_snapshot, plugin_transport, sync_fetch,
    sync_pull, sync_push, sync_resolve, sync_status, sync_test, update_sync_config,
};
use crate::gateway::admin::AdminError;
use crate::gateway::{Json, Shared};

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
    let (status, code) = match &err {
        SyncError::PluginNotInstalled => {
            (StatusCode::SERVICE_UNAVAILABLE, "sync_plugin_not_installed")
        }
        SyncError::Busy => (StatusCode::CONFLICT, "sync_busy"),
        SyncError::NotConfigured => (StatusCode::BAD_REQUEST, "sync_not_configured"),
        SyncError::HasConflicts(_) => (StatusCode::CONFLICT, "sync_conflicts"),
        SyncError::DecryptFailed(_) => (StatusCode::UNPROCESSABLE_ENTITY, "sync_decrypt_failed"),
        SyncError::UnmappedAbsolutePath(_) => (StatusCode::BAD_REQUEST, "unmapped_absolute_path"),
        SyncError::ExcludedPath(_) | SyncError::Invalid(_) => {
            (StatusCode::BAD_REQUEST, "invalid_input")
        }
        SyncError::NonFastForward => (StatusCode::CONFLICT, "non_fast_forward"),
        SyncError::RemoteTransport(_) | SyncError::Io(_) => {
            (StatusCode::BAD_GATEWAY, "sync_failed")
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "sync_failed"),
    };
    AdminError::new(status, code, err.to_string())
}

fn json_res<T>(res: Result<T, SyncError>) -> Result<Json<T>, AdminError> {
    res.map(Json).map_err(sync_err_to_admin)
}

async fn api_status(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    json_res(sync_status(&s).await)
}

async fn api_put_config(
    State(s): State<Arc<Shared>>,
    Json(mut req): Json<SyncConfigDto>,
) -> Result<Json<SyncConfigUpdateResponse>, AdminError> {
    if !req.remote_url.trim().is_empty()
        && let Some(backend) = plugin_transport::discover_sync_backend(&s).await
        && backend.normalize_target
    {
        let normalized =
            plugin_transport::normalize_target(&s, &backend, &req.remote_url, &req.branch)
                .await
                .map_err(sync_err_to_admin)?;
        req.remote_url = normalized.slug;
        req.branch = normalized.branch;
    }
    json_res(update_sync_config(&s, req))
}

async fn api_test(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncTestRequest>,
) -> Result<Json<SyncTestResult>, AdminError> {
    json_res(sync_test(&s, req).await)
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[deser(default)]
    include_secrets: bool,
}

async fn api_export(
    State(s): State<Arc<Shared>>,
    Query(q): Query<ExportQuery>,
) -> Result<Json<SyncGatewaySnapshot>, AdminError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).map_err(sync_err_to_admin)?;
    json_res(export_gateway_snapshot_with_pending(
        &s,
        &cfg,
        q.include_secrets,
        &[],
    ))
}

async fn api_import(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncGatewaySnapshot>,
) -> Result<Json<SyncImportResult>, AdminError> {
    json_res(import_gateway_snapshot(&s, &req).await)
}

async fn api_fetch(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    json_res(sync_fetch(&s).await)
}

async fn api_pull(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPullRequest>,
) -> Result<Json<SyncPullResult>, AdminError> {
    json_res(sync_pull(&s, req.apply).await)
}

async fn api_push(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPushRequest>,
) -> Result<Json<SyncPushResult>, AdminError> {
    json_res(sync_push(&s, req.message.as_deref()).await)
}

async fn api_resolve(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncResolveRequest>,
) -> Result<Json<SyncStatus>, AdminError> {
    json_res(sync_resolve(&s, &req.path, req.choice).await)
}
