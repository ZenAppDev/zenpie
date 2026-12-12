//! 浏览器扩展推理面 WS 路由（`/v1/browser/extension`）与管理面 HTTP 路由
//! （`/api/v1/browser`、`/api/v1/browser/setup`、`/api/v1/browser/extension.zip`）。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::paths;
use zenpie_host::bus::{ErrorCode, PluginError};

use super::{MAX_WS_MESSAGE_BYTES, validate_extension_origin};
use crate::gateway::Shared;
use crate::gateway::admin::{AdminError, AdminResult};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StatusQuery {
    plugin_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SetupRequest {
    plugin_id: Option<String>,
    gateway_url: Option<String>,
    target_dir: Option<String>,
    rotate_key: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ZipParams {
    plugin_id: Option<String>,
    gateway_url: Option<String>,
    rotate_key: bool,
}

/// 推理面浏览器扩展 WebSocket 路由（挂载于 `/v1/browser/extension`）。
pub(crate) fn inference_routes() -> Router<Arc<Shared>> {
    Router::new().route(paths::BROWSER_EXTENSION_WS, get(ws_extension))
}

/// 管理面浏览器扩展状态、本机释放与远程 Zip 下载路由（自动复用 `require_admin` 中间件）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::BROWSER_STATUS, get(browser_status))
        .route(paths::BROWSER_SETUP, post(browser_setup))
        .route(
            paths::BROWSER_EXTENSION_ZIP,
            get(browser_extension_zip_get).post(browser_extension_zip_post),
        )
}

async fn ws_extension(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if let Err(reason) = s.browser.precheck_ws_upgrade() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": {
                    "code": "browser_relay_inactive",
                    "message": reason,
                }
            })),
        )
            .into_response();
    }

    let origin_header = headers.get(ORIGIN).and_then(|v| v.to_str().ok());
    let origin = match validate_extension_origin(origin_header) {
        Ok(o) => o,
        Err(reason) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": {
                        "code": "forbidden_origin",
                        "message": reason,
                    }
                })),
            )
                .into_response();
        }
    };

    let ws = match ws {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };

    let relay = s.browser.clone();
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| relay.serve_ws(socket, origin))
}

async fn browser_status(
    State(s): State<Arc<Shared>>,
    Query(q): Query<StatusQuery>,
) -> AdminResult<Value> {
    let relay = s.browser.clone();
    let val = tokio::task::spawn_blocking(move || relay.status(q.plugin_id.as_deref()))
        .await
        .map_err(|e| {
            AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
        })?;
    Ok(Json(val))
}

async fn browser_setup(State(s): State<Arc<Shared>>, body: Bytes) -> AdminResult<Value> {
    let req: SetupRequest = if body.is_empty() {
        SetupRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                format!("解析请求 JSON 失败：{e}"),
            )
        })?
    };
    let relay = s.browser.clone();
    let res = tokio::task::spawn_blocking(move || {
        relay.install_extension_sync(
            req.plugin_id.as_deref(),
            req.gateway_url.as_deref(),
            req.target_dir.as_deref(),
            req.rotate_key,
        )
    })
    .await
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?
    .map_err(plugin_err_to_admin)?;
    Ok(Json(res))
}

async fn browser_extension_zip_get(
    State(s): State<Arc<Shared>>,
    Query(params): Query<ZipParams>,
) -> Result<Response, AdminError> {
    build_zip_response(s, params).await
}

async fn browser_extension_zip_post(
    State(s): State<Arc<Shared>>,
    body: Bytes,
) -> Result<Response, AdminError> {
    let params: ZipParams = if body.is_empty() {
        ZipParams::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                format!("解析请求 JSON 失败：{e}"),
            )
        })?
    };
    build_zip_response(s, params).await
}

async fn build_zip_response(s: Arc<Shared>, params: ZipParams) -> Result<Response, AdminError> {
    let relay = s.browser.clone();
    let built = tokio::task::spawn_blocking(move || {
        relay.build_extension_zip_sync(
            params.plugin_id.as_deref(),
            params.gateway_url.as_deref(),
            params.rotate_key,
        )
    })
    .await
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?
    .map_err(plugin_err_to_admin)?;

    let mut resp = (StatusCode::OK, built.bytes).into_response();
    let headers = resp.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(disp) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", built.filename))
    {
        headers.insert(CONTENT_DISPOSITION, disp);
    }
    Ok(resp)
}

fn plugin_err_to_admin(err: PluginError) -> AdminError {
    let status = match err.code {
        ErrorCode::DeviceUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::CapabilityDenied | ErrorCode::Refused => StatusCode::FORBIDDEN,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    AdminError::new(status, err.code.as_wit(), err.message)
}
