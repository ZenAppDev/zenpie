use axum::http::StatusCode;
use serde::Deserialize;
use zenpie_api::{
    SyncConfigDto, SyncGatewaySnapshot, SyncPullRequest, SyncPushRequest, SyncResolveRequest,
    SyncTestRequest,
};
use zenpie_x::sync::{SyncConfig, SyncError};

use super::{
    export_gateway_snapshot_with_pending, import_gateway_snapshot, plugin_transport, sync_fetch,
    sync_pull, sync_push, sync_resolve, sync_status, sync_test, update_sync_config,
};
use crate::gateway::Json;
use crate::gateway::admin::AdminError;
use crate::gateway::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["sync", "status"] => match method {
            "GET" => DispatchMatch::Handled(api_status(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "config"] => match method {
            "PUT" => DispatchMatch::Handled(api_put_config(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "test"] => match method {
            "POST" => DispatchMatch::Handled(api_test(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "export"] => match method {
            "GET" => DispatchMatch::Handled(api_export(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "import"] => match method {
            "POST" => DispatchMatch::Handled(api_import(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "fetch"] => match method {
            "POST" => DispatchMatch::Handled(api_fetch(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "pull"] => match method {
            "POST" => DispatchMatch::Handled(api_pull(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "push"] => match method {
            "POST" => DispatchMatch::Handled(api_push(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["sync", "resolve"] => match method {
            "POST" => DispatchMatch::Handled(api_resolve(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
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

async fn api_status(req: &RpcRequest) -> RpcResult {
    finish_admin(json_res(sync_status(&req.shared()).await))
}

async fn api_put_config(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let mut body: SyncConfigDto = req.json()?;
    if !body.remote_url.trim().is_empty()
        && let Some(backend) = plugin_transport::discover_sync_backend(&s).await
        && backend.normalize_target
    {
        let normalized =
            plugin_transport::normalize_target(&s, &backend, &body.remote_url, &body.branch)
                .await
                .map_err(sync_err_to_admin)?;
        body.remote_url = normalized.slug;
        body.branch = normalized.branch;
    }
    finish_admin(json_res(update_sync_config(&s, body)))
}

async fn api_test(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: SyncTestRequest = req.json()?;
    finish_admin(json_res(sync_test(&s, body).await))
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[serde(default)]
    include_secrets: bool,
}

async fn api_export(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let q: ExportQuery = req.query()?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).map_err(sync_err_to_admin)?;
    finish_admin(json_res(export_gateway_snapshot_with_pending(
        &s,
        &cfg,
        q.include_secrets,
        &[],
    )))
}

async fn api_import(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: SyncGatewaySnapshot = req.json()?;
    finish_admin(json_res(import_gateway_snapshot(&s, &body).await))
}

async fn api_fetch(req: &RpcRequest) -> RpcResult {
    finish_admin(json_res(sync_fetch(&req.shared()).await))
}

async fn api_pull(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: SyncPullRequest = req.json()?;
    finish_admin(json_res(sync_pull(&s, body.apply).await))
}

async fn api_push(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: SyncPushRequest = req.json()?;
    finish_admin(json_res(sync_push(&s, body.message.as_deref()).await))
}

async fn api_resolve(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: SyncResolveRequest = req.json()?;
    finish_admin(json_res(sync_resolve(&s, &body.path, body.choice).await))
}
