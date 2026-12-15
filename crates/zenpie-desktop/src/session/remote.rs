//! 远程服务器连通性探测、`.zenpie/data/desktop-nodes.json`（`0600` 文件）持久化与本机一键转发接入。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::client::AdminClient;
use zenpie_api::{
    AddPeerRequest, NetworkZone, NewKeyRequest, PeerHealth, PeerInfo, ProviderModelFetchStatus,
    UpdatePeerRequest,
};

use super::{ConnectRemoteRequest, RemoteProbeReport, WorkspaceServerSummary};
use crate::federation::{
    DesktopNodeRecord, DesktopNodeStore, derive_endpoints, infer_network_zone, sanitize_server_id,
};

#[derive(Debug, Clone, Default)]
pub(super) struct RemoteHealthEntry {
    pub(super) online: bool,
    pub(super) latency_ms: Option<u64>,
    pub(super) version: Option<String>,
    pub(super) last_error: Option<String>,
}

/// 根据桌面端实际连通的 `admin_url` 与服务器自报的 `inference_addr` 解析可达的 AI 接口地址。
///
/// Docker 容器内 `inference_addr` 常为 `0.0.0.0:3625` 或 `127.0.0.1:3625`，直接回传给远程桌面端无法连接；
/// 此处保留 `admin_url` 的真实可达主机名，并结合上报端口（当 `admin_url` 显式携带端口时）合成可达 URL。
pub(super) fn resolve_reachable_inference_url(
    admin_url: &str,
    reported_inference_addr: &str,
) -> String {
    let (normalized_admin, derived_inf) = derive_endpoints(admin_url, None, None)
        .unwrap_or_else(|_| (admin_url.to_string(), admin_url.to_string()));
    let reported = reported_inference_addr.trim().trim_end_matches('/');
    if reported.is_empty() {
        return derived_inf;
    }

    if (reported.starts_with("http://") || reported.starts_with("https://"))
        && !reported.contains("://0.0.0.0")
        && !reported.contains("://[")
        && (!reported.contains("://127.0.0.1") || normalized_admin.contains("://127.0.0.1"))
        && (!reported.contains("://localhost") || normalized_admin.contains("://localhost"))
    {
        return reported.to_string();
    }

    // 提取上报地址中的端口号（例如 `0.0.0.0:3625` -> `3625`），仅在 `admin_url` 带显式端口时替换端口。
    let reported_port = reported
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());
    if let Some(port) = reported_port
        && let Some((scheme, rest)) = normalized_admin.split_once("://")
    {
        let authority = rest.split('/').next().unwrap_or(rest);
        if let Some((host, admin_port_str)) = authority.rsplit_once(':')
            && !host.is_empty()
            && !admin_port_str.contains(']')
            && admin_port_str.parse::<u16>().is_ok()
        {
            return format!("{scheme}://{host}:{port}");
        }
    }
    derived_inf
}

fn default_server_name_from_url(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url);
    if rest.starts_with('[')
        && let Some(end) = rest.find(']')
    {
        return rest[1..end].to_string();
    }
    rest.rsplit_once(':')
        .map(|(h, p)| if p.parse::<u16>().is_ok() { h } else { rest })
        .unwrap_or(rest)
        .to_string()
}

/// 探测远程服务器管理接口（`GET /api/v1/status` + `X-Zenpie-Admin-Key`）并统计可用模型数。
pub(super) async fn probe_remote_server(
    admin_url: &str,
    admin_key: &str,
    http_template: Option<&AdminClient>,
) -> Result<RemoteProbeReport, String> {
    let clean_url = admin_url.trim().trim_end_matches('/');
    let clean_key = admin_key.trim();
    if clean_url.is_empty() {
        return Err("请填写远程服务器地址（或直接粘贴 zenpie://connect 配对串）".into());
    }
    if clean_key.is_empty() {
        return Err("请填写管理密钥（zpa_...），或粘贴完整 zenpie://connect 配对串".into());
    }
    let (normalized_admin, _) = derive_endpoints(clean_url, None, None)
        .map_err(|e| format!("服务器地址格式不正确：{e}"))?;
    let client = match http_template {
        Some(base) => base.with_shared_http(normalized_admin.as_str(), clean_key),
        None => AdminClient::new(normalized_admin.as_str(), clean_key)
            .map_err(|e| format!("无法初始化服务器连接：{e}"))?,
    };

    let started = Instant::now();
    let status = match tokio::time::timeout(Duration::from_secs(6), client.status()).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            return Err(format!("连接远程服务器失败：{e}"));
        }
        Err(_) => {
            return Err(
                "连接远程服务器超时（6 秒），请检查 IP、管理端口（默认 3626）与防火墙设置".into(),
            );
        }
    };
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    let inference_url = resolve_reachable_inference_url(&normalized_admin, &status.inference_addr);
    let zone = if status.zone != NetworkZone::Local {
        status.zone
    } else {
        infer_network_zone(&normalized_admin)
    };

    let model_count =
        match tokio::time::timeout(Duration::from_secs(3), client.provider_models()).await {
            Ok(Ok(pm)) => pm
                .providers
                .iter()
                .filter(|p| p.status == ProviderModelFetchStatus::Ok)
                .flat_map(|p| &p.models)
                .filter(|m| m.enabled)
                .count(),
            _ => 0,
        };

    Ok(RemoteProbeReport {
        admin_url: normalized_admin,
        inference_url,
        version: status.version,
        instance_id: status.instance_id,
        zone,
        model_count,
        latency_ms,
    })
}

pub(super) struct ConnectedRemoteOutcome {
    pub(super) record: DesktopNodeRecord,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) probe: RemoteProbeReport,
    pub(super) forwarding_warning: Option<String>,
}

/// 验证并保存远程服务器至 `DesktopNodeStore`（直接写入 `.zenpie/data/desktop-nodes.json` `0600` 文件），
/// 并在勾选「同时允许本机直接调用」时自动为本地服务注册/更新远程转发。
pub(super) async fn connect_remote_server(
    data_dir: &Path,
    local_admin: &AdminClient,
    req: ConnectRemoteRequest,
) -> Result<ConnectedRemoteOutcome, String> {
    let probe = probe_remote_server(&req.admin_url, &req.admin_key, Some(local_admin)).await?;

    let inference_url = if req.inference_url.trim().is_empty() {
        probe.inference_url.clone()
    } else {
        req.inference_url.trim().trim_end_matches('/').to_string()
    };
    let name = if req.name.trim().is_empty() {
        default_server_name_from_url(&probe.admin_url)
    } else {
        req.name.trim().to_string()
    };
    let id = req
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_server_id)
        .unwrap_or_else(|| sanitize_server_id(&name));
    let zone = if req.zone != NetworkZone::Local {
        req.zone
    } else {
        probe.zone
    };

    let record = DesktopNodeRecord {
        id: id.clone(),
        name: name.clone(),
        zone,
        env: None,
        inference_url: inference_url.clone(),
        admin_url: Some(probe.admin_url.clone()),
        admin_key: Some(req.admin_key.trim().to_string()),
    };

    let store_dir = data_dir.to_path_buf();
    let rec_for_store = record.clone();
    let managed_nodes = tokio::task::spawn_blocking(move || {
        DesktopNodeStore::in_data_dir(store_dir)
            .upsert(rec_for_store)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;

    let mut forwarding_warning = None;
    if req.allow_local_forwarding {
        let existing_peers = local_admin.peers().await.unwrap_or_default();
        let already_exists = existing_peers.iter().any(|p| p.id == id);

        let provided_api_key = req
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let api_key_for_peer = if provided_api_key.is_some() || already_exists {
            provided_api_key
        } else {
            // 若配对串未附带 `api_key`，通过已验证的管理接口自动签发一把本机转发专用调用密钥。
            let remote_client =
                local_admin.with_shared_http(probe.admin_url.as_str(), req.admin_key.trim());
            remote_client
                .add_api_key(&NewKeyRequest {
                    label: "desktop-local-forwarding".into(),
                    agent: None,
                    models: Vec::new(),
                    allowed_zones: Vec::new(),
                    allowed_envs: Vec::new(),
                    profile: None,
                })
                .await
                .ok()
                .map(|issued| issued.secret)
        };

        let allow_http = req.allow_insecure_http || inference_url.starts_with("http://");
        let peer_res = if already_exists {
            local_admin
                .update_peer(
                    &id,
                    &UpdatePeerRequest {
                        name: Some(name),
                        zone: Some(zone),
                        env: None,
                        inference_url: Some(inference_url),
                        admin_url: Some(probe.admin_url.clone()),
                        api_key: api_key_for_peer,
                        proxy: None,
                        enabled: Some(true),
                        allow_insecure_http: Some(allow_http),
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else if let Some(secret) = api_key_for_peer {
            local_admin
                .add_peer(&AddPeerRequest {
                    id,
                    name,
                    zone: Some(zone),
                    env: None,
                    inference_url,
                    admin_url: Some(probe.admin_url.clone()),
                    api_key: secret,
                    proxy: None,
                    extra_roots: Vec::new(),
                    allow_insecure_http: allow_http,
                    enabled: true,
                })
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else {
            Err("未能自动获取远程服务器的 AI 调用密钥，可在服务器详情中手动创建".into())
        };

        if let Err(err) = peer_res {
            forwarding_warning = Some(err);
        }
    }

    Ok(ConnectedRemoteOutcome {
        record,
        managed_nodes,
        probe,
        forwarding_warning,
    })
}

/// 合并 `DesktopNodeStore`（可管理服务器）与本地服务 `peers`（仅调用服务器）为顶栏切换器列表。
pub(super) fn build_workspace_summaries(
    managed: &[DesktopNodeRecord],
    local_peers: &[PeerInfo],
    health_cache: &BTreeMap<String, RemoteHealthEntry>,
) -> Vec<WorkspaceServerSummary> {
    let mut out = Vec::new();
    for rec in managed {
        let manageable = rec
            .admin_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
            && rec
                .admin_key
                .as_deref()
                .is_some_and(|k| !k.trim().is_empty());
        let peer_match = local_peers.iter().find(|p| p.id == rec.id);
        let (online, latency_ms, version, last_error) = if let Some(h) = health_cache.get(&rec.id) {
            (
                Some(h.online),
                h.latency_ms,
                h.version.clone(),
                h.last_error.clone(),
            )
        } else if let Some(peer) = peer_match {
            let is_online = match peer.health {
                PeerHealth::Online | PeerHealth::Degraded => Some(true),
                PeerHealth::Unreachable => Some(false),
                _ => None,
            };
            (is_online, peer.latency_ms, None, peer.last_error.clone())
        } else {
            (None, None, None, None)
        };
        out.push(WorkspaceServerSummary {
            id: rec.id.clone(),
            name: rec.name.clone(),
            zone: rec.zone,
            inference_url: rec.inference_url.clone(),
            admin_url: rec.admin_url.clone(),
            manageable,
            online,
            latency_ms,
            version,
            last_error,
        });
    }

    for peer in local_peers {
        if out.iter().any(|s| s.id == peer.id) {
            continue;
        }
        let online = match peer.health {
            PeerHealth::Online | PeerHealth::Degraded => Some(true),
            PeerHealth::Unreachable => Some(false),
            _ => None,
        };
        out.push(WorkspaceServerSummary {
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone: peer.zone,
            inference_url: peer.inference_url.clone(),
            admin_url: peer.admin_url.clone(),
            manageable: false,
            online,
            latency_ms: peer.latency_ms,
            version: None,
            last_error: peer.last_error.clone(),
        });
    }

    out
}

/// 并发刷新所有已配置管理密钥的远程服务器在线状态与延迟。
pub(super) async fn probe_all_managed_servers(
    managed: &[DesktopNodeRecord],
    http_template: Option<&AdminClient>,
) -> BTreeMap<String, RemoteHealthEntry> {
    let mut handles = Vec::new();
    for rec in managed {
        let (Some(url), Some(key)) = (rec.admin_url.clone(), rec.admin_key.clone()) else {
            continue;
        };
        if url.trim().is_empty() || key.trim().is_empty() {
            continue;
        }
        let id = rec.id.clone();
        let template = http_template.cloned();
        handles.push(tokio::spawn(async move {
            let entry = match probe_remote_server(&url, &key, template.as_ref()).await {
                Ok(rep) => RemoteHealthEntry {
                    online: true,
                    latency_ms: Some(rep.latency_ms),
                    version: Some(rep.version),
                    last_error: None,
                },
                Err(err) => RemoteHealthEntry {
                    online: false,
                    latency_ms: None,
                    version: None,
                    last_error: Some(err),
                },
            };
            (id, entry)
        }));
    }
    let mut map = BTreeMap::new();
    for h in handles {
        if let Ok((id, entry)) = h.await {
            map.insert(id, entry);
        }
    }
    map
}
