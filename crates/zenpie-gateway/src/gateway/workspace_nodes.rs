use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, ConnectWorkspaceNodeRequest, NetworkZone, PeerHealth, RemoteProbeReportDto,
    RemoteProbeRequest, Status, UpdatePeerRequest, UpdateWorkspaceNodeRequest, WorkspaceNodeDto,
    WorkspaceNodeProbeResult, paths,
};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

const NODES_FILE: &str = "desktop-nodes.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DesktopNodeRecord {
    id: String,
    name: String,
    zone: NetworkZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    env: Option<String>,
    inference_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin_key: Option<String>,
}

fn nodes_path(s: &Shared) -> PathBuf {
    s.dirs.data.join(NODES_FILE)
}

fn load_records(s: &Shared) -> Vec<DesktopNodeRecord> {
    let path = nodes_path(s);
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    zenpie_x::json::from_slice(&bytes).unwrap_or_default()
}

fn save_records(s: &Shared, records: &[DesktopNodeRecord]) -> Result<(), AdminError> {
    let bytes = zenpie_x::json::to_vec_pretty(records).map_err(|e| {
        AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
    })?;
    zenpie_x::atomic_write_restricted(&nodes_path(s), &bytes)
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))
}

fn normalize_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

fn sanitize_id(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '-' || lower == '_' {
            out.push(lower);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let s = out.trim_matches('-').to_string();
    if s.is_empty() { "node".into() } else { s }
}

fn derive_admin_and_inference(raw: &str, explicit_inf: Option<&str>) -> (String, String) {
    let admin = normalize_url(raw);
    let inf = explicit_inf
        .map(normalize_url)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if let Some((scheme, rest)) = admin.split_once("://") {
                let host_port = rest.split('/').next().unwrap_or(rest);
                if let Some((host, port)) = host_port.rsplit_once(':')
                    && port.parse::<u16>().ok() == Some(zenpie_api::DEFAULT_ADMIN_PORT)
                {
                    return format!("{scheme}://{host}:{}", zenpie_api::DEFAULT_INFERENCE_PORT);
                }
            }
            admin.clone()
        });
    (admin, inf)
}

fn build_dtos(s: &Shared) -> Vec<WorkspaceNodeDto> {
    let records = load_records(s);
    let peers = s.list_peers();
    let mut out = Vec::new();
    for r in &records {
        let peer = peers.iter().find(|p| p.id == r.id);
        let manageable = r.admin_url.as_deref().is_some_and(|u| !u.trim().is_empty())
            && r.admin_key.as_deref().is_some_and(|k| !k.trim().is_empty());
        out.push(WorkspaceNodeDto {
            id: r.id.clone(),
            name: r.name.clone(),
            zone: r.zone,
            env: r.env.clone(),
            inference_url: r.inference_url.clone(),
            admin_url: r.admin_url.clone(),
            admin_key: r.admin_key.clone(),
            api_key: None,
            proxy: peer.and_then(|p| p.proxy.clone()),
            enabled: peer.is_none_or(|p| p.enabled),
            allow_insecure_http: peer.is_some_and(|p| p.allow_insecure_http),
            manageable,
            online: peer.and_then(|p| match p.health {
                PeerHealth::Online | PeerHealth::Degraded => Some(true),
                PeerHealth::Unreachable => Some(false),
                _ => None,
            }),
            latency_ms: peer.and_then(|p| p.latency_ms),
            version: None,
            last_error: peer.and_then(|p| p.last_error.clone()),
        });
    }
    for p in peers {
        if records.iter().any(|r| r.id == p.id) {
            continue;
        }
        out.push(WorkspaceNodeDto {
            id: p.id,
            name: p.name,
            zone: p.zone,
            env: p.env,
            inference_url: p.inference_url,
            admin_url: p.admin_url,
            admin_key: None,
            api_key: None,
            proxy: p.proxy,
            enabled: p.enabled,
            allow_insecure_http: p.allow_insecure_http,
            manageable: false,
            online: match p.health {
                PeerHealth::Online | PeerHealth::Degraded => Some(true),
                PeerHealth::Unreachable => Some(false),
                _ => None,
            },
            latency_ms: p.latency_ms,
            version: None,
            last_error: p.last_error,
        });
    }
    out
}

async fn probe_remote(
    s: &Shared,
    admin_url: &str,
    admin_key: &str,
) -> Result<RemoteProbeReportDto, AdminError> {
    let (norm_admin, norm_inf) = derive_admin_and_inference(admin_url, None);
    let client = s.http_client();
    let status_url = format!("{norm_admin}{}", paths::STATUS);
    let started = Instant::now();
    let resp = client
        .get(&status_url)
        .header(zenpie_api::ADMIN_HEADER, admin_key.trim())
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| {
            AdminError::new(
                StatusCode::BAD_GATEWAY,
                "probe_failed",
                format!("连接远程服务器失败：{e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "probe_failed",
            format!("远程服务器返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let body = resp
        .bytes()
        .await
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "probe_failed", e.to_string()))?;
    let status: Status = zenpie_x::json::from_slice(&body)
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "probe_failed", e.to_string()))?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let zone = if status.zone == NetworkZone::Local {
        NetworkZone::infer_from_url(&norm_admin)
    } else {
        status.zone
    };
    let inference_url = if status.inference_addr.trim().is_empty() {
        norm_inf
    } else {
        derive_admin_and_inference(&norm_admin, Some(&status.inference_addr)).1
    };
    Ok(RemoteProbeReportDto {
        admin_url: norm_admin,
        inference_url,
        version: status.version,
        instance_id: status.instance_id,
        zone,
        model_count: 0,
        latency_ms,
    })
}

async fn mint_remote_api_key(s: &Shared, admin_url: &str, admin_key: &str) -> Option<String> {
    let url = format!("{}{}", admin_url.trim_end_matches('/'), paths::API_KEYS);
    let body = zenpie_x::json::to_vec(&json!({"label": "desktop-local-forwarding"})).ok()?;
    let resp = s
        .http_client()
        .post(url)
        .header(zenpie_api::ADMIN_HEADER, admin_key.trim())
        .header("content-type", "application/json")
        .body(body)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    let issued: zenpie_api::NewKeyResponse = zenpie_x::json::from_slice(&bytes).ok()?;
    Some(issued.secret)
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::WORKSPACE_NODES, get(list_nodes).post(connect_node))
        .route(paths::WORKSPACE_NODES_PROBE, post(probe_raw_node))
        .route(
            "/api/v1/workspace/nodes/{id}",
            put(update_node).delete(remove_node),
        )
        .route("/api/v1/workspace/nodes/{id}/probe", post(probe_saved_node))
}

async fn list_nodes(State(s): State<Arc<Shared>>) -> AdminResult<Vec<WorkspaceNodeDto>> {
    s.require_local_host()?;
    Ok(Json(build_dtos(&s)))
}

async fn probe_raw_node(
    State(s): State<Arc<Shared>>,
    Json(req): Json<RemoteProbeRequest>,
) -> AdminResult<RemoteProbeReportDto> {
    s.require_local_host()?;
    Ok(Json(
        probe_remote(&s, &req.admin_url, &req.admin_key).await?,
    ))
}

async fn probe_saved_node(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<WorkspaceNodeProbeResult> {
    s.require_local_host()?;
    let rec = load_records(&s)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("未找到远程服务器 {id}"),
            )
        })?;
    let (Some(url), Some(key)) = (rec.admin_url.as_deref(), rec.admin_key.as_deref()) else {
        return Ok(Json(WorkspaceNodeProbeResult {
            id,
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some("未配置管理密钥".into()),
        }));
    };
    match probe_remote(&s, url, key).await {
        Ok(rep) => Ok(Json(WorkspaceNodeProbeResult {
            id,
            online: true,
            latency_ms: Some(rep.latency_ms),
            version: Some(rep.version),
            last_error: None,
        })),
        Err(e) => Ok(Json(WorkspaceNodeProbeResult {
            id,
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some(e.to_string()),
        })),
    }
}

async fn connect_node(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ConnectWorkspaceNodeRequest>,
) -> AdminResult<Vec<WorkspaceNodeDto>> {
    s.require_local_host()?;
    let (norm_admin, norm_inf) =
        derive_admin_and_inference(&req.admin_url, Some(&req.inference_url));
    let id = req
        .id
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .map(sanitize_id)
        .unwrap_or_else(|| sanitize_id(&req.name));
    let mut records = load_records(&s);
    let rec = DesktopNodeRecord {
        id: id.clone(),
        name: if req.name.trim().is_empty() {
            id.clone()
        } else {
            req.name.trim().to_string()
        },
        zone: req.zone,
        env: None,
        inference_url: norm_inf.clone(),
        admin_url: Some(norm_admin.clone()),
        admin_key: (!req.admin_key.trim().is_empty()).then(|| req.admin_key.trim().to_string()),
    };
    match records.iter_mut().find(|r| r.id == id) {
        Some(slot) => *slot = rec,
        None => records.push(rec),
    }
    save_records(&s, &records)?;
    if req.allow_local_forwarding {
        let api_key = match req.api_key.filter(|k| !k.trim().is_empty()) {
            Some(k) => Some(k),
            None if !req.admin_key.trim().is_empty() => {
                mint_remote_api_key(&s, &norm_admin, &req.admin_key).await
            }
            None => None,
        };
        if let Some(api_key) = api_key {
            let exists = s.list_peers().iter().any(|p| p.id == id);
            if exists {
                let _ = s
                    .update_peer(
                        &id,
                        UpdatePeerRequest {
                            name: Some(req.name.clone()),
                            zone: Some(req.zone),
                            inference_url: Some(norm_inf),
                            admin_url: Some(norm_admin),
                            api_key: Some(api_key),
                            allow_insecure_http: Some(req.allow_insecure_http),
                            enabled: Some(true),
                            ..UpdatePeerRequest::default()
                        },
                    )
                    .await;
            } else {
                let _ = s
                    .add_peer(AddPeerRequest {
                        id: id.clone(),
                        name: req.name,
                        zone: Some(req.zone),
                        inference_url: norm_inf,
                        admin_url: Some(norm_admin),
                        api_key,
                        allow_insecure_http: req.allow_insecure_http,
                        enabled: true,
                        ..AddPeerRequest::default()
                    })
                    .await;
            }
        }
    }
    s.emit("workspace.nodes_changed", json!({"id": id}));
    Ok(Json(build_dtos(&s)))
}

async fn update_node(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateWorkspaceNodeRequest>,
) -> AdminResult<Vec<WorkspaceNodeDto>> {
    s.require_local_host()?;
    let mut records = load_records(&s);
    if let Some(slot) = records.iter_mut().find(|r| r.id == id) {
        slot.name = req.name.trim().to_string();
        if let Some(z) = req.zone {
            slot.zone = z;
        }
        slot.env = req.env.clone();
        slot.inference_url = normalize_url(&req.inference_url);
        if let Some(adm) = req.admin_url.as_deref() {
            let norm = normalize_url(adm);
            slot.admin_url = (!norm.is_empty()).then_some(norm);
        }
        if let Some(k) = req.admin_key.as_deref() {
            let t = k.trim();
            if !t.is_empty() {
                slot.admin_key = Some(t.to_string());
            }
        }
        save_records(&s, &records)?;
    }
    if s.list_peers().iter().any(|p| p.id == id) {
        let _ = s
            .update_peer(
                &id,
                UpdatePeerRequest {
                    name: Some(req.name),
                    zone: req.zone,
                    env: req.env,
                    inference_url: Some(normalize_url(&req.inference_url)),
                    admin_url: req.admin_url.map(|u| normalize_url(&u)),
                    api_key: req.api_key.filter(|k| !k.trim().is_empty()),
                    proxy: req.proxy,
                    enabled: Some(req.enabled),
                    allow_insecure_http: Some(req.allow_insecure_http),
                },
            )
            .await;
    }
    s.emit("workspace.nodes_changed", json!({"id": id}));
    Ok(Json(build_dtos(&s)))
}

async fn remove_node(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    s.require_local_host()?;
    let mut records = load_records(&s);
    records.retain(|r| r.id != id);
    save_records(&s, &records)?;
    if s.list_peers().iter().any(|p| p.id == id) {
        let _ = s.remove_peer(&id);
    }
    s.emit("workspace.nodes_changed", json!({"removed": id}));
    Ok(Json(json!({"ok": true})))
}
