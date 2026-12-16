//! 远程服务器连通性探测、`.zenpie/data/desktop-nodes.json`（`0600` 文件）持久化与本机一键转发接入。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::client::AdminClient;
use zenpie_api::{
    AddPeerRequest, NetworkZone, NewKeyRequest, PeerHealth, PeerInfo, ProviderModelFetchStatus,
    UpdatePeerRequest,
};

use super::views::{load_managed_nodes, push_runtime_views};
use super::worker::WorkspaceRuntime;
use super::{
    ConnectRemoteRequest, RemoteProbeReport, Update, UpdateRemoteServerRequest,
    WorkspaceServerSummary,
};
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

/// 轻量探测远程服务器管理接口（仅请求 `GET /api/v1/status`），用于后台列表健康态刷新。
pub(super) async fn probe_remote_health(
    admin_url: &str,
    admin_key: &str,
    http_template: Option<&AdminClient>,
) -> RemoteHealthEntry {
    let clean_url = admin_url.trim().trim_end_matches('/');
    let clean_key = admin_key.trim();
    if clean_url.is_empty() || clean_key.is_empty() {
        return RemoteHealthEntry {
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some("未配置远程服务器管理接口地址或管理密钥".into()),
        };
    }
    let normalized_admin = match derive_endpoints(clean_url, None, None) {
        Ok((adm, _)) => adm,
        Err(e) => {
            return RemoteHealthEntry {
                online: false,
                latency_ms: None,
                version: None,
                last_error: Some(format!("服务器地址格式不正确：{e}")),
            };
        }
    };
    let client = match http_template {
        Some(base) => base.with_shared_http(normalized_admin.as_str(), clean_key),
        None => match AdminClient::new(normalized_admin.as_str(), clean_key) {
            Ok(c) => c,
            Err(e) => {
                return RemoteHealthEntry {
                    online: false,
                    latency_ms: None,
                    version: None,
                    last_error: Some(format!("无法初始化服务器连接：{e}")),
                };
            }
        },
    };
    let started = Instant::now();
    match tokio::time::timeout(Duration::from_secs(6), client.status()).await {
        Ok(Ok(status)) => RemoteHealthEntry {
            online: true,
            latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
            version: Some(status.version),
            last_error: None,
        },
        Ok(Err(e)) => RemoteHealthEntry {
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some(format!("连接远程服务器失败：{e}")),
        },
        Err(_) => RemoteHealthEntry {
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some(
                "连接远程服务器超时（6 秒），请检查 IP、管理端口（默认 3626）与防火墙设置".into(),
            ),
        },
    }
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

pub(super) struct UpdatedRemoteOutcome {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) health: Option<RemoteHealthEntry>,
    pub(super) forwarding_warning: Option<String>,
}

/// 将编辑表单提交应用到 `DesktopNodeStore` 中的受管节点列表（纯持久化辅助函数）。
///
/// 返回 `(是否命中或写入了桌面端节点, 最新节点列表, 实际保存的记录)`。
pub(super) fn apply_desktop_node_update(
    store: &DesktopNodeStore,
    req: &UpdateRemoteServerRequest,
) -> Result<(bool, Vec<DesktopNodeRecord>, Option<DesktopNodeRecord>), String> {
    let mut list = store.load().map_err(|e| e.to_string())?;
    let trimmed_inf = req.inference_url.trim().trim_end_matches('/').to_string();
    let trimmed_admin = req
        .admin_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let trimmed_env = req
        .env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let provided_admin_key = req
        .admin_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if let Some(existing) = list.iter_mut().find(|r| r.id == req.id) {
        let trimmed_name = req.name.trim();
        if !trimmed_name.is_empty() {
            existing.name = trimmed_name.to_string();
        }
        if let Some(zone) = req.zone {
            existing.zone = zone;
        }
        existing.env = trimmed_env;
        if !trimmed_inf.is_empty() {
            existing.inference_url = trimmed_inf;
        }
        existing.admin_url = trimmed_admin;
        if let Some(key) = provided_admin_key {
            existing.admin_key = Some(key);
        }
        let saved = existing.clone();
        store.save(&list).map_err(|e| e.to_string())?;
        return Ok((true, list, Some(saved)));
    }

    if let Some(admin_key) = provided_admin_key {
        let resolved_admin = trimmed_admin.unwrap_or_else(|| {
            derive_endpoints(&trimmed_inf, None, None)
                .map(|(adm, _)| adm)
                .unwrap_or_else(|_| trimmed_inf.clone())
        });
        let resolved_zone = req
            .zone
            .unwrap_or_else(|| infer_network_zone(&resolved_admin));
        let resolved_name = {
            let n = req.name.trim();
            if n.is_empty() {
                req.id.clone()
            } else {
                n.to_string()
            }
        };
        let rec = DesktopNodeRecord {
            id: req.id.clone(),
            name: resolved_name,
            zone: resolved_zone,
            env: trimmed_env,
            inference_url: trimmed_inf,
            admin_url: Some(resolved_admin),
            admin_key: Some(admin_key),
        };
        list.push(rec.clone());
        store.save(&list).map_err(|e| e.to_string())?;
        return Ok((true, list, Some(rec)));
    }

    Ok((false, list, None))
}

/// 更新远程服务器信息：同步落盘 `.zenpie/data/desktop-nodes.json`（`0600`）与本地服务上游节点。
pub(super) async fn update_remote_server(
    data_dir: &Path,
    local_admin: &AdminClient,
    req: UpdateRemoteServerRequest,
) -> Result<UpdatedRemoteOutcome, String> {
    let inference_url = req.inference_url.trim().trim_end_matches('/').to_string();
    if inference_url.is_empty() {
        return Err("请填写远程服务器的 AI 接口地址".into());
    }

    let store_dir = data_dir.to_path_buf();
    let req_for_store = req.clone();
    let (touched_desktop, managed_nodes, saved_record) = tokio::task::spawn_blocking(move || {
        let store = DesktopNodeStore::in_data_dir(store_dir);
        apply_desktop_node_update(&store, &req_for_store)
    })
    .await
    .map_err(|e| e.to_string())??;

    let existing_peers = local_admin.peers().await.unwrap_or_default();
    let matched_peer = existing_peers.iter().find(|p| p.id == req.id).cloned();

    let name = {
        let trimmed = req.name.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else if let Some(rec) = &saved_record {
            rec.name.clone()
        } else if let Some(peer) = &matched_peer {
            peer.name.clone()
        } else {
            req.id.clone()
        }
    };

    let env_opt = req
        .env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let admin_url_opt = req
        .admin_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let proxy_opt = req
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let api_key_opt = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut forwarding_warning = None;
    if matched_peer.is_some() {
        let update_req = UpdatePeerRequest {
            name: Some(name.clone()),
            zone: req.zone,
            env: Some(env_opt.clone().unwrap_or_default()),
            inference_url: Some(inference_url.clone()),
            admin_url: Some(admin_url_opt.clone().unwrap_or_default()),
            api_key: api_key_opt,
            proxy: Some(proxy_opt.clone().unwrap_or_default()),
            enabled: Some(req.enabled),
            allow_insecure_http: Some(req.allow_insecure_http),
        };
        if let Err(err) = local_admin.update_peer(&req.id, &update_req).await {
            if touched_desktop {
                forwarding_warning = Some(err.to_string());
            } else {
                return Err(err.to_string());
            }
        }
    } else if req.enabled || api_key_opt.is_some() {
        let resolved_api_key = if let Some(secret) = api_key_opt {
            Some(secret)
        } else if req.enabled
            && let Some(rec) = &saved_record
            && let (Some(url), Some(key)) = (&rec.admin_url, &rec.admin_key)
            && !url.trim().is_empty()
            && !key.trim().is_empty()
        {
            let normalized_admin = derive_endpoints(url, None, None)
                .map(|(adm, _)| adm)
                .unwrap_or_else(|_| url.trim().trim_end_matches('/').to_string());
            let remote_client = local_admin.with_shared_http(normalized_admin.as_str(), key.trim());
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
        } else {
            None
        };

        if let Some(api_key) = resolved_api_key {
            let add_req = AddPeerRequest {
                id: req.id.clone(),
                name: name.clone(),
                zone: req.zone,
                env: env_opt,
                inference_url: inference_url.clone(),
                admin_url: admin_url_opt,
                api_key,
                proxy: proxy_opt,
                extra_roots: Vec::new(),
                allow_insecure_http: req.allow_insecure_http
                    || inference_url.starts_with("http://"),
                enabled: req.enabled,
            };
            if let Err(err) = local_admin.add_peer(&add_req).await {
                if touched_desktop {
                    forwarding_warning = Some(err.to_string());
                } else {
                    return Err(err.to_string());
                }
            }
        } else if req.enabled {
            let msg = "未能自动获取远程服务器的 AI 调用密钥，请填写 AI 调用密钥后再开启本机调用"
                .to_string();
            if touched_desktop {
                forwarding_warning = Some(msg);
            } else {
                return Err(msg);
            }
        }
    } else if !touched_desktop {
        return Err(format!("未找到远程服务器 {}", req.id));
    }

    let health = if let Some(rec) = &saved_record
        && let (Some(url), Some(key)) = (&rec.admin_url, &rec.admin_key)
        && !url.trim().is_empty()
        && !key.trim().is_empty()
    {
        match probe_remote_server(url, key, Some(local_admin)).await {
            Ok(rep) => Some(RemoteHealthEntry {
                online: true,
                latency_ms: Some(rep.latency_ms),
                version: Some(rep.version),
                last_error: None,
            }),
            Err(err) => Some(RemoteHealthEntry {
                online: false,
                latency_ms: None,
                version: None,
                last_error: Some(err),
            }),
        }
    } else {
        None
    };

    Ok(UpdatedRemoteOutcome {
        id: req.id,
        name,
        managed_nodes,
        health,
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
                PeerHealth::Probing => None,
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
            env: rec
                .env
                .clone()
                .or_else(|| peer_match.and_then(|p| p.env.clone())),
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
            PeerHealth::Probing => None,
            PeerHealth::Unreachable => Some(false),
            _ => None,
        };
        out.push(WorkspaceServerSummary {
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone: peer.zone,
            env: peer.env.clone(),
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
            let entry = probe_remote_health(&url, &key, template.as_ref()).await;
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

/// 启动阶段并发探测所有受管节点，并按节点完成顺序逐个回流结果，避免单台离线阻塞其余节点状态刷新。
pub(super) fn spawn_initial_managed_probes(
    managed: &[DesktopNodeRecord],
    http_template: &AdminClient,
    probe_tx: &UnboundedSender<(String, RemoteHealthEntry)>,
) {
    for rec in managed {
        let (Some(url), Some(key)) = (rec.admin_url.clone(), rec.admin_key.clone()) else {
            continue;
        };
        if url.trim().is_empty() || key.trim().is_empty() {
            continue;
        }
        let id = rec.id.clone();
        let template = http_template.clone();
        let tx = probe_tx.clone();
        tokio::spawn(async move {
            let entry = probe_remote_health(&url, &key, Some(&template)).await;
            let _ = tx.send((id, entry));
        });
    }
}

pub(super) async fn handle_probe_managed_server(
    rt: &mut WorkspaceRuntime,
    id: String,
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::RemoteServerProbing {
        id: id.clone(),
        testing: true,
    });
    rt.wake_ui();
    rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
    if let Some(rec) = rt.managed_nodes.iter().find(|r| r.id == id).cloned() {
        if let (Some(url), Some(key)) = (&rec.admin_url, &rec.admin_key)
            && !url.trim().is_empty()
            && !key.trim().is_empty()
        {
            match probe_remote_server(url, key, Some(&rt.local_admin)).await {
                Ok(rep) => {
                    rt.remote_health.insert(
                        id.clone(),
                        RemoteHealthEntry {
                            online: true,
                            latency_ms: Some(rep.latency_ms),
                            version: Some(rep.version.clone()),
                            last_error: None,
                        },
                    );
                    rt.emit_workspace_state(tx);
                    let _ = tx.send(Update::Notice(format!(
                        "远程服务器「{}」连接正常（v{} · {} ms）",
                        rec.name, rep.version, rep.latency_ms
                    )));
                }
                Err(err) => {
                    rt.remote_health.insert(
                        id.clone(),
                        RemoteHealthEntry {
                            online: false,
                            latency_ms: None,
                            version: None,
                            last_error: Some(err.clone()),
                        },
                    );
                    rt.emit_workspace_state(tx);
                    let _ = tx.send(Update::Error(format!(
                        "远程服务器「{}」连接失败：{err}",
                        rec.name
                    )));
                }
            }
        } else {
            let _ = tx.send(Update::Error(format!(
                "远程服务器「{}」未配置管理接口地址或管理密钥",
                rec.name
            )));
        }
    } else {
        let _ = tx.send(Update::Error(format!("未找到远程服务器 {id}")));
    }
    let _ = tx.send(Update::RemoteServerProbing { id, testing: false });
    rt.wake_ui();
}

pub(super) async fn handle_update_remote_server(
    rt: &mut WorkspaceRuntime,
    req: UpdateRemoteServerRequest,
    tx: &UnboundedSender<Update>,
) {
    match update_remote_server(&rt.data_dir, &rt.local_admin, req).await {
        Ok(outcome) => {
            rt.managed_nodes = outcome.managed_nodes;
            if let Some(entry) = outcome.health {
                rt.remote_health.insert(outcome.id.clone(), entry);
            }
            rt.refresh_local_peers().await;
            rt.emit_workspace_state(tx);
            if rt.active_workspace.is_local() {
                push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
            }
            if let Some(warn) = outcome.forwarding_warning {
                let _ = tx.send(Update::Notice(format!(
                    "已更新远程服务器「{}」（本机转发同步提示：{warn}）",
                    outcome.name
                )));
            } else {
                let _ = tx.send(Update::Notice(format!(
                    "已更新远程服务器「{}」",
                    outcome.name
                )));
            }
        }
        Err(err) => {
            let _ = tx.send(Update::Error(err));
        }
    }
}

pub(super) async fn handle_probe_peer(
    rt: &mut WorkspaceRuntime,
    id: String,
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::RemoteServerProbing {
        id: id.clone(),
        testing: true,
    });
    rt.wake_ui();
    match rt.admin.probe_peer(&id).await {
        Ok(info) => {
            if rt.active_workspace.is_local()
                && let Some(rec) = rt.managed_nodes.iter().find(|r| r.id == id).cloned()
                && let (Some(url), Some(key)) = (&rec.admin_url, &rec.admin_key)
                && !url.trim().is_empty()
                && !key.trim().is_empty()
            {
                let entry = match probe_remote_server(url, key, Some(&rt.local_admin)).await {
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
                rt.remote_health.insert(id.clone(), entry);
            }
            let _ = tx.send(Update::Notice(format!(
                "远程服务器 {} 连接测试完成（{:?}）",
                info.name, info.health
            )));
            if rt.active_workspace.is_local() {
                rt.refresh_local_peers().await;
                rt.emit_workspace_state(tx);
            }
            push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
        }
        Err(e) => {
            let _ = tx.send(Update::Error(e.to_string()));
        }
    }
    let _ = tx.send(Update::RemoteServerProbing { id, testing: false });
    rt.wake_ui();
}
