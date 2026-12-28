use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use serde_json::{Value, json};
use zenpie_api::paths;
use zenpie_x::{atomic_write, load_json_or_quarantine};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new().route(paths::PREFS, get(get_prefs).put(put_prefs))
}

pub(crate) fn load_prefs_value(s: &Shared) -> Value {
    let path = s.dirs.config.join(DESKTOP_PREFS_FILE);
    let (val, _): (Value, _) = load_json_or_quarantine(&path);
    if val.is_object() { val } else { json!({}) }
}

async fn get_prefs(State(s): State<Arc<Shared>>) -> Json<Value> {
    Json(load_prefs_value(&s))
}

async fn put_prefs(State(s): State<Arc<Shared>>, Json(val): Json<Value>) -> AdminResult<Value> {
    if !val.is_object() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "偏好设置必须是 JSON 对象",
        ));
    }
    let path = s.dirs.config.join(DESKTOP_PREFS_FILE);
    let bytes = zenpie_x::json::to_vec_pretty(&val)
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()))?;
    atomic_write(&path, &bytes).map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "io_error",
            format!("保存 {DESKTOP_PREFS_FILE} 失败：{e}"),
        )
    })?;
    s.emit("prefs.updated", json!({}));
    Ok(Json(val))
}
