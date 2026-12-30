use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPeerRequest, NetworkZone, NewKeyRequest, PeerHealth, PeerInfo, ProviderModelFetchStatus,
    Status, UpdatePeerRequest,
};

use super::quota_cache::{invalidate_quota_stamp, spawn_quota_refresh};
use super::views::{load_managed_nodes, push_runtime_views};
use super::worker::WorkspaceRuntime;
use super::{
    ConnectRemoteRequest, RemoteProbeReport, Update, UpdateRemoteServerRequest,
    WorkspaceServerSummary,
};
use crate::client::AdminClient;
use crate::federation::{
    DesktopNodeRecord, DesktopNodeStore, derive_endpoints, infer_network_zone, sanitize_server_id,
};
use crate::i18n::{HostKey, host_f, host_t};

#[derive(Debug, Clone, Default)]
pub struct RemoteHealthEntry {
    pub online: bool,
    pub latency_ms: Option<u64>,
    pub version: Option<String>,
    pub last_error: Option<String>,
}

impl RemoteHealthEntry {
    fn offline(msg: impl Into<String>) -> Self {
        Self {
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some(msg.into()),
        }
    }

    fn from_probe(res: Result<RemoteProbeReport, String>) -> (Self, Option<RemoteProbeReport>) {
        match res {
            Ok(rep) => (
                Self {
                    online: true,
                    latency_ms: Some(rep.latency_ms),
                    version: Some(rep.version.clone()),
                    last_error: None,
                },
                Some(rep),
            ),
            Err(err) => (Self::offline(err), None),
        }
    }
}

fn trimmed_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn trimmed_url_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
}

fn record_admin_creds(rec: &DesktopNodeRecord) -> Option<(&str, &str)> {
    let url = rec.admin_url.as_deref()?.trim();
    let key = rec.admin_key.as_deref()?.trim();
    (!url.is_empty() && !key.is_empty()).then_some((url, key))
}

fn peer_online_state(health: PeerHealth) -> Option<bool> {
    match health {
        PeerHealth::Online | PeerHealth::Degraded => Some(true),
        PeerHealth::Unreachable => Some(false),
        _ => None,
    }
}

async fn probe_status(
    admin_url: &str,
    admin_key: &str,
) -> Result<(String, AdminClient, Status, u64), String> {
    let (normalized_admin, _) = derive_endpoints(admin_url, None, None).map_err(|e| {
        let detail = e.to_string();
        host_f(HostKey::SessionInvalidServerUrl, &[("detail", &detail)])
    })?;
    let client = AdminClient::for_remote(&normalized_admin, admin_key);
    let started = Instant::now();
    let status = match tokio::time::timeout(Duration::from_secs(6), client.status()).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let detail = e.to_string();
            return Err(host_f(HostKey::RemoteConnectFailed, &[("detail", &detail)]));
        }
        Err(_) => {
            return Err(host_t(HostKey::RemoteTimeout6s).into());
        }
    };
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok((normalized_admin, client, status, latency_ms))
}

async fn issue_forwarding_key(admin_url: &str, admin_key: &str) -> Option<String> {
    let normalized = derive_endpoints(admin_url, None, None)
        .map(|(adm, _)| adm)
        .unwrap_or_else(|_| admin_url.trim().trim_end_matches('/').to_string());
    AdminClient::for_remote(normalized.as_str(), admin_key.trim())
        .add_api_key(&NewKeyRequest {
            label: "desktop-local-forwarding".into(),
            ..NewKeyRequest::default()
        })
        .await
        .ok()
        .map(|issued| issued.secret)
}

pub fn resolve_reachable_inference_url(admin_url: &str, reported_inference_addr: &str) -> String {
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
    if let Some(port) = reported
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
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
        .map_or(url, |(_, r)| r)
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

pub async fn probe_remote_health(admin_url: &str, admin_key: &str) -> RemoteHealthEntry {
    let (clean_url, clean_key) = (admin_url.trim().trim_end_matches('/'), admin_key.trim());
    if clean_url.is_empty() || clean_key.is_empty() {
        return RemoteHealthEntry::offline(host_t(HostKey::RemoteMissingAdminConfig));
    }
    match probe_status(clean_url, clean_key).await {
        Ok((_, _, status, latency_ms)) => RemoteHealthEntry {
            online: true,
            latency_ms: Some(latency_ms),
            version: Some(status.version),
            last_error: None,
        },
        Err(err) => RemoteHealthEntry::offline(err),
    }
}

pub async fn probe_remote_server(
    admin_url: &str,
    admin_key: &str,
) -> Result<RemoteProbeReport, String> {
    let (clean_url, clean_key) = (admin_url.trim().trim_end_matches('/'), admin_key.trim());
    if clean_url.is_empty() {
        return Err(host_t(HostKey::RemoteEnterAddress).into());
    }
    if clean_key.is_empty() {
        return Err(host_t(HostKey::RemoteEnterAdminKey).into());
    }
    let (normalized_admin, client, status, latency_ms) = probe_status(clean_url, clean_key).await?;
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

pub struct ConnectedRemoteOutcome {
    pub record: DesktopNodeRecord,
    pub managed_nodes: Vec<DesktopNodeRecord>,
    pub probe: RemoteProbeReport,
    pub forwarding_warning: Option<String>,
}

pub async fn connect_remote_server(
    data_dir: &Path,
    local_admin: Option<&AdminClient>,
    req: ConnectRemoteRequest,
) -> Result<ConnectedRemoteOutcome, String> {
    let probe = probe_remote_server(&req.admin_url, &req.admin_key).await?;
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
    let id = trimmed_opt(&req.id)
        .map(|s| sanitize_server_id(&s))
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
    if req.allow_local_forwarding
        && let Some(local_admin) = local_admin
    {
        let already_exists = local_admin
            .peers()
            .await
            .unwrap_or_default()
            .iter()
            .any(|p| p.id == id);
        let provided_key = trimmed_opt(&req.api_key);
        let api_key_for_peer = if provided_key.is_some() || already_exists {
            provided_key
        } else {
            issue_forwarding_key(&probe.admin_url, &req.admin_key).await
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
                        admin_key: None,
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
                    admin_key: None,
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
            Err(host_t(HostKey::RemoteAutoApiKeyFailed).into())
        };
        forwarding_warning = peer_res.err();
    }
    Ok(ConnectedRemoteOutcome {
        record,
        managed_nodes,
        probe,
        forwarding_warning,
    })
}

pub struct UpdatedRemoteOutcome {
    pub id: String,
    pub name: String,
    pub managed_nodes: Vec<DesktopNodeRecord>,
    pub health: Option<RemoteHealthEntry>,
    pub forwarding_warning: Option<String>,
}

pub fn apply_desktop_node_update(
    store: &DesktopNodeStore,
    req: &UpdateRemoteServerRequest,
) -> Result<(bool, Vec<DesktopNodeRecord>, Option<DesktopNodeRecord>), String> {
    let mut list = store.load().map_err(|e| e.to_string())?;
    let trimmed_inf = req.inference_url.trim().trim_end_matches('/').to_string();
    let trimmed_admin = trimmed_url_opt(&req.admin_url);
    let trimmed_env = trimmed_opt(&req.env);
    let provided_admin_key = trimmed_opt(&req.admin_key);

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
        let n = req.name.trim();
        let rec = DesktopNodeRecord {
            id: req.id.clone(),
            name: if n.is_empty() {
                req.id.clone()
            } else {
                n.to_string()
            },
            zone: req
                .zone
                .unwrap_or_else(|| infer_network_zone(&resolved_admin)),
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

pub async fn update_remote_server(
    data_dir: &Path,
    local_admin: Option<&AdminClient>,
    req: UpdateRemoteServerRequest,
) -> Result<UpdatedRemoteOutcome, String> {
    let inference_url = req.inference_url.trim().trim_end_matches('/').to_string();
    if inference_url.is_empty() {
        return Err(host_t(HostKey::RemoteEnterInferenceUrl).into());
    }
    let store_dir = data_dir.to_path_buf();
    let req_for_store = req.clone();
    let (touched_desktop, managed_nodes, saved_record) = tokio::task::spawn_blocking(move || {
        let store = DesktopNodeStore::in_data_dir(store_dir);
        apply_desktop_node_update(&store, &req_for_store)
    })
    .await
    .map_err(|e| e.to_string())??;

    let matched_peer = match local_admin {
        Some(adm) => adm
            .peers()
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|p| p.id == req.id),
        None => None,
    };
    let name = {
        let trimmed = req.name.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            saved_record
                .as_ref()
                .map(|r| r.name.clone())
                .or_else(|| matched_peer.as_ref().map(|p| p.name.clone()))
                .unwrap_or_else(|| req.id.clone())
        }
    };
    let (env_opt, admin_url_opt, proxy_opt, api_key_opt) = (
        trimmed_opt(&req.env),
        trimmed_url_opt(&req.admin_url),
        trimmed_opt(&req.proxy),
        trimmed_opt(&req.api_key),
    );
    let mut forwarding_warning = None;
    let warn_or_err = |msg: String, warn: &mut Option<String>| -> Result<(), String> {
        if touched_desktop {
            *warn = Some(msg);
            Ok(())
        } else {
            Err(msg)
        }
    };

    if let Some(local_admin) = local_admin {
        if matched_peer.is_some() {
            let update_req = UpdatePeerRequest {
                name: Some(name.clone()),
                zone: req.zone,
                env: Some(env_opt.unwrap_or_default()),
                inference_url: Some(inference_url),
                admin_url: Some(admin_url_opt.unwrap_or_default()),
                admin_key: None,
                api_key: api_key_opt,
                proxy: Some(proxy_opt.unwrap_or_default()),
                enabled: Some(req.enabled),
                allow_insecure_http: Some(req.allow_insecure_http),
            };
            if let Err(err) = local_admin.update_peer(&req.id, &update_req).await {
                warn_or_err(err.to_string(), &mut forwarding_warning)?;
            }
        } else if req.enabled || api_key_opt.is_some() {
            let resolved_api_key = match api_key_opt {
                Some(secret) => Some(secret),
                None if req.enabled => match saved_record.as_ref().and_then(record_admin_creds) {
                    Some((url, key)) => issue_forwarding_key(url, key).await,
                    None => None,
                },
                None => None,
            };
            if let Some(api_key) = resolved_api_key {
                let add_req = AddPeerRequest {
                    id: req.id.clone(),
                    name: name.clone(),
                    zone: req.zone,
                    env: env_opt,
                    inference_url: inference_url.clone(),
                    admin_url: admin_url_opt,
                    admin_key: None,
                    api_key,
                    proxy: proxy_opt,
                    extra_roots: Vec::new(),
                    allow_insecure_http: req.allow_insecure_http
                        || inference_url.starts_with("http://"),
                    enabled: req.enabled,
                };
                if let Err(err) = local_admin.add_peer(&add_req).await {
                    warn_or_err(err.to_string(), &mut forwarding_warning)?;
                }
            } else if req.enabled {
                warn_or_err(
                    host_t(HostKey::RemoteAutoApiKeyRequired).into(),
                    &mut forwarding_warning,
                )?;
            }
        } else if !touched_desktop {
            return Err(host_f(HostKey::FedUnknownNode, &[("id", &req.id)]));
        }
    } else if !touched_desktop {
        return Err(host_f(HostKey::FedUnknownNode, &[("id", &req.id)]));
    }

    let health = match saved_record.as_ref().and_then(record_admin_creds) {
        Some((url, key)) => {
            Some(RemoteHealthEntry::from_probe(probe_remote_server(url, key).await).0)
        }
        None => None,
    };
    Ok(UpdatedRemoteOutcome {
        id: req.id,
        name,
        managed_nodes,
        health,
        forwarding_warning,
    })
}

pub fn build_workspace_summaries(
    managed: &[DesktopNodeRecord],
    local_peers: &[PeerInfo],
    health_cache: &BTreeMap<String, RemoteHealthEntry>,
) -> Vec<WorkspaceServerSummary> {
    let mut out = Vec::with_capacity(managed.len() + local_peers.len());
    for rec in managed {
        let peer_match = local_peers.iter().find(|p| p.id == rec.id);
        let (online, latency_ms, version, last_error) = if let Some(h) = health_cache.get(&rec.id) {
            (
                Some(h.online),
                h.latency_ms,
                h.version.clone(),
                h.last_error.clone(),
            )
        } else if let Some(peer) = peer_match {
            (
                peer_online_state(peer.health),
                peer.latency_ms,
                None,
                peer.last_error.clone(),
            )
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
            manageable: record_admin_creds(rec).is_some(),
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
        out.push(WorkspaceServerSummary {
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone: peer.zone,
            env: peer.env.clone(),
            inference_url: peer.inference_url.clone(),
            admin_url: peer.admin_url.clone(),
            manageable: false,
            online: peer_online_state(peer.health),
            latency_ms: peer.latency_ms,
            version: None,
            last_error: peer.last_error.clone(),
        });
    }
    out
}

pub async fn probe_all_managed_servers(
    managed: &[DesktopNodeRecord],
) -> BTreeMap<String, RemoteHealthEntry> {
    let handles: Vec<_> = managed
        .iter()
        .filter_map(|rec| {
            let (url, key) = record_admin_creds(rec)?;
            let (id, url, key) = (rec.id.clone(), url.to_string(), key.to_string());
            Some(tokio::spawn(async move {
                (id, probe_remote_health(&url, &key).await)
            }))
        })
        .collect();
    let mut map = BTreeMap::new();
    for h in handles {
        if let Ok((id, entry)) = h.await {
            map.insert(id, entry);
        }
    }
    map
}

pub fn spawn_initial_managed_probes(
    managed: &[DesktopNodeRecord],
    probe_tx: &UnboundedSender<(String, RemoteHealthEntry)>,
) {
    for rec in managed {
        let Some((url, key)) = record_admin_creds(rec) else {
            continue;
        };
        let (id, url, key, tx) = (
            rec.id.clone(),
            url.to_string(),
            key.to_string(),
            probe_tx.clone(),
        );
        tokio::spawn(async move {
            let _ = tx.send((id, probe_remote_health(&url, &key).await));
        });
    }
}

pub async fn handle_probe_managed_server(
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
    match rt.managed_nodes.iter().find(|r| r.id == id).cloned() {
        Some(rec) => match record_admin_creds(&rec) {
            Some((url, key)) => {
                let (entry, rep) =
                    RemoteHealthEntry::from_probe(probe_remote_server(url, key).await);
                let err_msg = entry.last_error.clone();
                rt.remote_health.insert(id.clone(), entry);
                rt.emit_workspace_state(tx);
                if let Some(rep) = rep {
                    let ms = rep.latency_ms.to_string();
                    let _ = tx.send(Update::Notice(host_f(
                        HostKey::RemoteTestOk,
                        &[("name", &rec.name), ("version", &rep.version), ("ms", &ms)],
                    )));
                } else {
                    let detail = err_msg.unwrap_or_default();
                    let _ = tx.send(Update::Error(host_f(
                        HostKey::RemoteTestFailed,
                        &[("name", &rec.name), ("detail", &detail)],
                    )));
                }
            }
            None => {
                let _ = tx.send(Update::Error(host_f(
                    HostKey::RemoteTestUnconfigured,
                    &[("name", &rec.name)],
                )));
            }
        },
        None => {
            let _ = tx.send(Update::Error(host_f(
                HostKey::FedUnknownNode,
                &[("id", &id)],
            )));
        }
    }
    let _ = tx.send(Update::RemoteServerProbing { id, testing: false });
    rt.wake_ui();
}

pub async fn handle_update_remote_server(
    rt: &mut WorkspaceRuntime,
    req: UpdateRemoteServerRequest,
    tx: &UnboundedSender<Update>,
) {
    match update_remote_server(&rt.data_dir, rt.local_admin.as_ref(), req).await {
        Ok(outcome) => {
            rt.managed_nodes = outcome.managed_nodes;
            if let Some(entry) = outcome.health {
                rt.remote_health.insert(outcome.id.clone(), entry);
            }
            rt.refresh_local_peers().await;
            rt.emit_workspace_state(tx);
            if rt.active_workspace.is_local()
                && let Some(admin) = rt.active_admin().cloned()
            {
                push_runtime_views(&admin, tx).await;
                invalidate_quota_stamp(&rt.last_quota_fetch);
                spawn_quota_refresh(
                    admin,
                    tx.clone(),
                    Arc::clone(&rt.quota_in_flight),
                    Arc::clone(&rt.last_quota_fetch),
                    (Arc::clone(&rt.workspace_gen), rt.current_gen()),
                    false,
                    false,
                    true,
                );
            }
            let msg = match outcome.forwarding_warning {
                Some(warn) => host_f(
                    HostKey::RemoteUpdatedWarn,
                    &[("name", &outcome.name), ("warn", &warn)],
                ),
                None => host_f(HostKey::RemoteUpdated, &[("name", &outcome.name)]),
            };
            let _ = tx.send(Update::Notice(msg));
        }
        Err(err) => {
            let _ = tx.send(Update::Error(err));
        }
    }
}

pub async fn handle_probe_peer(
    rt: &mut WorkspaceRuntime,
    id: String,
    tx: &UnboundedSender<Update>,
) {
    let Some(admin) = rt.require_active_admin(tx) else {
        return;
    };
    let _ = tx.send(Update::RemoteServerProbing {
        id: id.clone(),
        testing: true,
    });
    rt.wake_ui();
    match admin.probe_peer(&id).await {
        Ok(info) => {
            if rt.active_workspace.is_local()
                && let Some(rec) = rt.managed_nodes.iter().find(|r| r.id == id).cloned()
                && let Some((url, key)) = record_admin_creds(&rec)
            {
                let (entry, _) = RemoteHealthEntry::from_probe(probe_remote_server(url, key).await);
                rt.remote_health.insert(id.clone(), entry);
            }
            let status = format!("{:?}", info.health);
            let _ = tx.send(Update::Notice(host_f(
                HostKey::RemoteTestCompleted,
                &[("name", &info.name), ("status", &status)],
            )));
            if rt.active_workspace.is_local() {
                rt.refresh_local_peers().await;
                rt.emit_workspace_state(tx);
            }
            push_runtime_views(&admin, tx).await;
        }
        Err(e) => {
            let _ = tx.send(Update::Error(e.to_string()));
        }
    }
    let _ = tx.send(Update::RemoteServerProbing { id, testing: false });
    rt.wake_ui();
}
