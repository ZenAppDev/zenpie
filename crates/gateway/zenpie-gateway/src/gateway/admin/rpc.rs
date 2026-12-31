use std::sync::Arc;

use axum::http::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;
use zenpie_api::ApiError;

use crate::gateway::state::PeerLocality;
use crate::gateway::{Json, Shared};

use super::{AdminError, AdminResult};

pub(crate) struct RpcRequest {
    pub(crate) shared: Arc<Shared>,
    pub(crate) query: Option<String>,
    pub(crate) body: Vec<u8>,
    pub(crate) peer_locality: PeerLocality,
}

pub(crate) struct RpcResponse {
    pub(crate) status: StatusCode,
    pub(crate) body: Vec<u8>,
}

pub(crate) type RpcResult = Result<RpcResponse, AdminError>;

pub(crate) enum DispatchMatch {
    Handled(RpcResult),
    MethodNotAllowed,
    NotFound,
}

impl RpcRequest {
    pub(crate) fn shared(&self) -> Arc<Shared> {
        Arc::clone(&self.shared)
    }

    pub(crate) fn json<T: DeserializeOwned>(&self) -> Result<T, AdminError> {
        if self.body.is_empty() {
            return Err(AdminError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "invalid_request",
                "Expected request with `Content-Type: application/json`",
            ));
        }
        zenpie_x::json::from_slice(&self.body).map_err(json_decode_err)
    }

    pub(crate) fn opt_json<T: DeserializeOwned>(&self) -> Result<Option<T>, AdminError> {
        if self.body.is_empty() {
            Ok(None)
        } else {
            self.json().map(Some)
        }
    }

    pub(crate) fn query<T: DeserializeOwned>(&self) -> Result<T, AdminError> {
        crate::gateway::decode_query(self.query.as_deref().unwrap_or(""))
            .map_err(|msg| AdminError::new(StatusCode::BAD_REQUEST, "invalid_query", msg))
    }
}

#[inline(never)]
fn json_decode_err(err: zenpie_x::json::JsonError) -> AdminError {
    let status = if err.is_data() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::BAD_REQUEST
    };
    AdminError::new(status, "invalid_json", err.to_string())
}

impl RpcResponse {
    pub(crate) fn json<T: Serialize>(value: &T) -> RpcResult {
        Self::with_status(StatusCode::OK, value)
    }

    pub(crate) fn with_status<T: Serialize>(status: StatusCode, value: &T) -> RpcResult {
        let body = zenpie_x::json::to_vec(value).map_err(|e| {
            AdminError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "encode_error",
                e.to_string(),
            )
        })?;
        Ok(Self { status, body })
    }
}

pub(crate) fn finish_admin<T: Serialize>(res: AdminResult<T>) -> RpcResult {
    res.and_then(|Json(v)| RpcResponse::json(&v))
}

macro_rules! try_dispatch {
    ($expr:expr) => {
        match $expr {
            Ok(value) => value,
            Err(err) => return $crate::gateway::admin::rpc::DispatchMatch::Handled(Err(err)),
        }
    };
}

pub(crate) use try_dispatch;

#[inline(never)]
pub(crate) fn encode_admin_error(err: AdminError) -> (u16, Vec<u8>) {
    let status = err.0.as_u16();
    let bytes = zenpie_x::json::to_vec(&ApiError {
        code: err.1,
        message: err.2,
    })
    .unwrap_or_default();
    (status, bytes)
}

#[inline(never)]
pub(crate) fn empty_status(status: StatusCode) -> (u16, Vec<u8>) {
    (status.as_u16(), Vec::new())
}

#[inline(never)]
pub(crate) fn decode_path_segments(path: &str) -> Result<Option<Vec<String>>, AdminError> {
    let Some(rest) = path.strip_prefix("/api/v1/") else {
        return Ok(None);
    };
    let mut segs = Vec::new();
    for raw in rest.split('/') {
        if raw.is_empty() {
            return Ok(None);
        }
        segs.push(percent_decode(raw)?);
    }
    Ok(Some(segs))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[inline(never)]
fn percent_decode(raw: &str) -> Result<String, AdminError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex_val);
            let lo = bytes.get(i + 2).copied().and_then(hex_val);
            let (Some(hi), Some(lo)) = (hi, lo) else {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_path",
                    "无效路径",
                ));
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| AdminError::new(StatusCode::BAD_REQUEST, "invalid_path", "无效路径"))
}
