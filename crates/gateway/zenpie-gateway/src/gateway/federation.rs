use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::gateway::Json;
use serde::{Deserialize, Serialize};
use zenpie_api::{
    AddPeerRequest, FederationCatalog, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest,
    federation_headers, paths,
};
use zenpie_core::config::{GatewayConfig, PeerRecord, validate_peer_url};
use zenpie_core::crypto::generate_secret;
use zenpie_x::json::{Value, json};

use super::admin::rpc::{DispatchMatch, RpcRequest, try_dispatch};
use super::admin::{AdminError, ok_admin};
use super::{GatewayError, Shared};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstanceIdentity {
    instance_id: String,
}

pub(crate) fn load_or_create_instance_id(
    data_dir: &Path,
    cfg: &mut GatewayConfig,
) -> Result<String, GatewayError> {
    let path = data_dir.join("instance.json");
    if let Ok(raw) = std::fs::read(&path)
        && let Ok(parsed) = zenpie_x::json::from_slice::<InstanceIdentity>(&raw)
        && !parsed.instance_id.trim().is_empty()
    {
        if cfg.instance_id != parsed.instance_id {
            cfg.instance_id = parsed.instance_id.clone();
        }
        return Ok(parsed.instance_id);
    }
    let id = if !cfg.instance_id.trim().is_empty() {
        cfg.instance_id.clone()
    } else {
        let raw = generate_secret("inst").map_err(|e| GatewayError::Config(e.to_string()))?;
        raw.chars().take(25).collect()
    };
    cfg.instance_id = id.clone();
    let bytes = zenpie_x::json::to_vec_pretty(&InstanceIdentity {
        instance_id: id.clone(),
    })
    .map_err(|e| GatewayError::Config(e.to_string()))?;
    zenpie_x::atomic_write(&path, &bytes).map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(id)
}

pub(crate) fn valid_peer_id(id: &str) -> bool {
    !id.is_empty()
        && id != "local"
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone)]
pub(crate) struct PeerRuntime {
    pub(crate) instance_id: Option<String>,
    pub(crate) health: PeerHealth,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) last_error: Option<String>,
    pub(crate) catalog: Option<Arc<FederationCatalog>>,
    pub(crate) consecutive_failures: u32,
}

impl Default for PeerRuntime {
    fn default() -> Self {
        Self {
            instance_id: None,
            health: PeerHealth::Probing,
            latency_ms: None,
            last_error: None,
            catalog: None,
            consecutive_failures: 0,
        }
    }
}

impl PeerRuntime {
    fn disabled() -> Self {
        Self {
            health: PeerHealth::Unreachable,
            ..Self::default()
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct PeerManager {
    epoch: std::sync::atomic::AtomicU64,
    states: Mutex<BTreeMap<String, PeerRuntime>>,
    clients: Mutex<BTreeMap<String, Arc<zenpie_x::http::Client>>>,
    keys: Mutex<BTreeMap<String, (String, String)>>,
}

impl PeerManager {
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(std::sync::atomic::Ordering::Acquire)
    }

    fn bump_epoch(&self) {
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    fn lock_states(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, PeerRuntime>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_clients(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<zenpie_x::http::Client>>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_keys(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, (String, String)>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn runtime(&self, id: &str) -> PeerRuntime {
        self.lock_states().get(id).cloned().unwrap_or_default()
    }

    pub(crate) fn set_runtime(&self, id: &str, rt: PeerRuntime) {
        self.lock_states().insert(id.to_string(), rt);
        self.bump_epoch();
    }

    pub(crate) fn remove(&self, id: &str) {
        self.lock_states().remove(id);
        self.lock_clients().remove(id);
        self.lock_keys().remove(id);
        self.bump_epoch();
    }

    pub(crate) fn get_or_build_client(
        &self,
        network: &zenpie_x::proxy::NetworkConfig,
        global: &zenpie_core::config::NetSettings,
        peer: &PeerRecord,
    ) -> Result<Arc<zenpie_x::http::Client>, GatewayError> {
        let cached = self.lock_clients().get(&peer.id).cloned();
        if let Some(cached) = cached {
            return Ok(cached);
        }
        let built = Arc::new(build_peer_http(network, global, peer)?);
        let mut clients = self.lock_clients();
        Ok(Arc::clone(
            clients
                .entry(peer.id.clone())
                .or_insert_with(|| Arc::clone(&built)),
        ))
    }

    pub(crate) fn invalidate_client(&self, id: &str) {
        self.lock_clients().remove(id);
    }

    pub(crate) fn clear_http_clients(&self) {
        self.lock_clients().clear();
        self.lock_keys().clear();
    }

    pub(crate) fn cached_or_decrypt_key(
        &self,
        peer_id: &str,
        sealed: &str,
        decrypt: impl FnOnce() -> Result<String, GatewayError>,
    ) -> Result<String, GatewayError> {
        if let Some((cached_sealed, secret)) = self.lock_keys().get(peer_id)
            && cached_sealed == sealed
        {
            return Ok(secret.clone());
        }
        let secret = decrypt()?;
        self.lock_keys()
            .insert(peer_id.to_string(), (sealed.to_string(), secret.clone()));
        Ok(secret)
    }

    pub(crate) fn record_outcome(
        &self,
        id: &str,
        health: PeerHealth,
        latency_ms: Option<u64>,
        err: Option<String>,
    ) {
        let mut map = self.lock_states();
        let entry = map.entry(id.to_string()).or_default();
        entry.health = health;
        if let Some(ms) = latency_ms {
            entry.latency_ms = Some(ms);
        }
        entry.last_error = err;
        if health == PeerHealth::Online {
            entry.consecutive_failures = 0;
        } else {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        }
        drop(map);
        self.bump_epoch();
    }

    pub(crate) fn with_peer_catalog<R>(
        &self,
        id: &str,
        f: impl FnOnce(Option<&FederationCatalog>) -> R,
    ) -> R {
        let states = self.lock_states();
        f(states.get(id).and_then(|rt| rt.catalog.as_deref()))
    }

    pub(crate) fn catalogs(&self) -> BTreeMap<String, (PeerHealth, Arc<FederationCatalog>)> {
        self.lock_states()
            .iter()
            .filter_map(|(id, rt)| rt.catalog.clone().map(|c| (id.clone(), (rt.health, c))))
            .collect()
    }
}

fn is_loopback_peer_url(raw_url: &str) -> bool {
    let Ok(parsed) = zenpie_x::url::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    bare.eq_ignore_ascii_case("localhost")
        || bare.eq_ignore_ascii_case("localhost.localdomain")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

pub(crate) fn build_peer_http(
    active_network: &zenpie_x::proxy::NetworkConfig,
    global: &zenpie_core::config::NetSettings,
    peer: &PeerRecord,
) -> Result<zenpie_x::http::Client, GatewayError> {
    let (proxy, no_proxy, network) = match peer.proxy.as_deref().map(str::trim) {
        Some("direct") => (None, true, None),
        Some(p) if !p.is_empty() && p != "inherit" => (Some(p.to_string()), false, None),
        _ if is_loopback_peer_url(&peer.inference_url) => (None, true, None),
        _ => (global.proxy.clone(), false, Some(active_network.clone())),
    };
    let mut net = zenpie_core::net::NetConfig {
        proxy,
        no_proxy,
        network,
        max_redirects: 0,
        ..zenpie_core::net::NetConfig::default()
    };
    for path in global.extra_roots.iter().chain(peer.extra_roots.iter()) {
        net.extra_roots_pem.push(std::fs::read(path).map_err(|e| {
            GatewayError::Config(format!("读取 Peer 根证书 {} 失败：{e}", path.display()))
        })?);
    }
    zenpie_core::net::plugin_http_client(&net, true)
        .map_err(|e| GatewayError::Invalid(e.to_string()))
}

fn to_peer_info(rec: &PeerRecord, rt: &PeerRuntime) -> PeerInfo {
    let models = rt
        .catalog
        .as_ref()
        .map_or_else(Vec::new, |c| c.models.clone());
    let mcp_services = rt
        .catalog
        .as_deref()
        .map(zenpie_api::resolved_federation_mcp_services)
        .unwrap_or_default();
    PeerInfo {
        id: rec.id.clone(),
        name: if rec.name.is_empty() {
            rec.id.clone()
        } else {
            rec.name.clone()
        },
        instance_id: rt.instance_id.clone(),
        zone: NetworkZone::parse_lossy(&rec.zone),
        env: rec.env.clone(),
        inference_url: rec.inference_url.clone(),
        admin_url: rec.admin_url.clone(),
        has_admin_key: rec.admin_key.is_some(),
        enabled: rec.enabled,
        health: if rec.enabled {
            rt.health
        } else {
            PeerHealth::Unreachable
        },
        latency_ms: rt.latency_ms,
        last_error: rt.last_error.clone(),
        model_count: models.len(),
        models,
        mcp_tool_count: rt.catalog.as_ref().map_or(0, |c| c.mcp_tools.len()),
        mcp_services,
        revision: rt.catalog.as_ref().map_or(0, |c| c.revision),
        proxy: rec.proxy.clone(),
        allow_insecure_http: rec.allow_insecure_http,
    }
}

const MAX_PEER_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_PEER_ERROR_READ_BYTES: usize = 16 * 1024;
const MAX_PEER_ERROR_SNIPPET_BYTES: usize = 512;

fn truncate_error_snippet(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", trimmed[..end].trim_end())
}

async fn fetch_peer_catalog(
    self_instance_id: &str,
    client: &zenpie_x::http::Client,
    inference_url: &str,
    api_key: &str,
) -> Result<(FederationCatalog, u64), (PeerHealth, String)> {
    let url = format!(
        "{}{}",
        inference_url.trim_end_matches('/'),
        paths::FEDERATION_CATALOG
    );
    let t0 = Instant::now();
    let resp = client
        .get(&url)
        .header("authorization", format!("Bearer {api_key}"))
        .header(federation_headers::VIA, self_instance_id)
        .header(federation_headers::HOPS_REMAINING, "0")
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| (PeerHealth::Unreachable, format!("远程服务器不可达：{e}")))?;
    let latency = t0.elapsed().as_millis() as u64;
    let status = resp.status();
    if !status.is_success() {
        let health = if status.is_server_error() || status.as_u16() == 429 {
            PeerHealth::Degraded
        } else {
            PeerHealth::Unreachable
        };
        let bytes = zenpie_x::http::read_bounded_prefix(resp, MAX_PEER_ERROR_READ_BYTES).await;
        let msg = String::from_utf8_lossy(&bytes);
        let snippet = truncate_error_snippet(&msg, MAX_PEER_ERROR_SNIPPET_BYTES);
        return Err((health, format!("HTTP {}: {snippet}", status.as_u16())));
    }
    let bytes = zenpie_x::http::read_bounded_bytes(resp, MAX_PEER_CATALOG_BYTES)
        .await
        .map_err(|e| (PeerHealth::Degraded, format!("读取目录失败：{e}")))?;
    let catalog: FederationCatalog = zenpie_x::json::from_slice(&bytes).map_err(|e| {
        (
            PeerHealth::Degraded,
            format!("远程服务器返回的模型与工具列表格式错误：{e}"),
        )
    })?;
    Ok((catalog, latency))
}

impl Shared {
    pub(crate) fn list_peers(&self) -> Vec<PeerInfo> {
        let cfg = self.config();
        cfg.peers
            .iter()
            .map(|rec| {
                let rt = self.peers.runtime(&rec.id);
                to_peer_info(rec, &rt)
            })
            .collect()
    }

    pub(crate) fn peer_record_and_key(
        &self,
        peer_id: &str,
    ) -> Result<(PeerRecord, String), GatewayError> {
        let cfg = self.config();
        let rec = cfg
            .peers
            .iter()
            .find(|p| p.id == peer_id)
            .cloned()
            .ok_or_else(|| GatewayError::NotFound(format!("远程服务器 {peer_id}")))?;
        let secret = self
            .peers
            .cached_or_decrypt_key(peer_id, &rec.api_key, || {
                cfg.peer_api_key(&self.key, peer_id)
                    .map_err(|e| GatewayError::Config(e.to_string()))
            })?;
        Ok((rec, secret))
    }

    pub(crate) async fn add_peer(&self, req: AddPeerRequest) -> Result<PeerInfo, GatewayError> {
        let id = req.id.trim().to_string();
        if !valid_peer_id(&id) {
            return Err(GatewayError::Invalid(format!(
                "服务器标识 `{id}` 不合法：仅允许小写字母、数字、'-'、'_' 且不能为 `local`"
            )));
        }
        if self.config().peers.iter().any(|p| p.id == id) {
            return Err(GatewayError::Invalid(format!("远程服务器 `{id}` 已存在")));
        }
        if req.api_key.trim().is_empty() {
            return Err(GatewayError::Invalid("缺少远程服务器 AI 调用密钥".into()));
        }
        let inference_url = req.inference_url.trim().trim_end_matches('/').to_string();
        let zone = req
            .zone
            .unwrap_or_else(|| NetworkZone::infer_from_url(&inference_url));
        validate_peer_url(&inference_url).map_err(GatewayError::Invalid)?;

        let sealed = GatewayConfig::seal_peer_api_key(&self.key, &id, req.api_key.trim())
            .map_err(|e| GatewayError::Config(e.to_string()))?;
        let sealed_admin_key = req
            .admin_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|secret| {
                GatewayConfig::seal_peer_admin_key(&self.key, &id, secret)
                    .map_err(|e| GatewayError::Config(e.to_string()))
            })
            .transpose()?;
        let record = PeerRecord {
            id: id.clone(),
            name: if req.name.trim().is_empty() {
                id.clone()
            } else {
                req.name.trim().to_string()
            },
            zone: zone.as_str().to_string(),
            env: req.env.filter(|s| !s.trim().is_empty()),
            inference_url: inference_url.clone(),
            admin_url: req
                .admin_url
                .map(|u| u.trim().trim_end_matches('/').to_string())
                .filter(|u| !u.is_empty()),
            api_key: sealed,
            admin_key: sealed_admin_key,
            proxy: req.proxy.filter(|p| !p.trim().is_empty()),
            extra_roots: req.extra_roots.into_iter().map(PathBuf::from).collect(),
            allow_insecure_http: req.allow_insecure_http,
            enabled: req.enabled,
        };
        let net_snap = self.network.load();
        let client = build_peer_http(&net_snap, &self.config().net, &record)?;

        let mut rt = if record.enabled {
            PeerRuntime::default()
        } else {
            PeerRuntime::disabled()
        };
        if record.enabled {
            match fetch_peer_catalog(
                self.instance_id(),
                &client,
                &record.inference_url,
                req.api_key.trim(),
            )
            .await
            {
                Ok((catalog, latency)) => {
                    if catalog.instance_id == self.instance_id() {
                        return Err(GatewayError::Invalid(
                            "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                        ));
                    }
                    rt.instance_id = Some(catalog.instance_id.clone());
                    rt.health = PeerHealth::Online;
                    rt.latency_ms = Some(latency);
                    rt.last_error = None;
                    rt.catalog = Some(Arc::new(catalog));
                }
                Err((health, err)) => {
                    if err.contains("federation_loop_detected") {
                        return Err(GatewayError::Invalid(
                            "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                        ));
                    }
                    rt.health = health;
                    rt.last_error = Some(err);
                }
            }
        }

        let mut edit = self.begin_config_edit("peer.added");
        if edit.config.peers.iter().any(|p| p.id == id) {
            return Err(GatewayError::Invalid(format!("远程服务器 `{id}` 已存在")));
        }
        edit.config.peers.push(record.clone());
        edit.commit()?;
        self.peers.set_runtime(&id, rt.clone());
        self.quota_cache.invalidate_remote(&id);
        let info = to_peer_info(&record, &rt);
        self.emit(
            "peer.state_changed",
            json!({"id": id, "health": info.health, "latency_ms": info.latency_ms}),
        );
        if rt.catalog.is_some() {
            self.emit("peer.catalog_changed", json!({"id": info.id}));
        }
        Ok(info)
    }

    pub(crate) async fn update_peer(
        &self,
        id: &str,
        req: UpdatePeerRequest,
    ) -> Result<PeerInfo, GatewayError> {
        let (candidate_rec, candidate_secret, new_sealed_key, new_admin_key) = {
            let cfg = self.config();
            let existing = cfg
                .peers
                .iter()
                .find(|p| p.id == id)
                .ok_or_else(|| GatewayError::NotFound(format!("远程服务器 {id}")))?;
            let next_url = req
                .inference_url
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .unwrap_or_else(|| existing.inference_url.clone());
            validate_peer_url(&next_url).map_err(GatewayError::Invalid)?;
            let mut rec = existing.clone();
            if let Some(name) = &req.name {
                rec.name = name.clone();
            }
            if let Some(zone) = req.zone {
                rec.zone = zone.as_str().to_string();
            }
            if req.env.is_some() {
                rec.env = req.env.clone().filter(|s| !s.trim().is_empty());
            }
            rec.inference_url = next_url;
            if req.admin_url.is_some() {
                rec.admin_url = req
                    .admin_url
                    .as_deref()
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty());
            }
            let (plain_secret, new_sealed) = if let Some(secret) = req
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let sealed = GatewayConfig::seal_peer_api_key(&self.key, id, secret)
                    .map_err(|e| GatewayError::Config(e.to_string()))?;
                rec.api_key = sealed.clone();
                (secret.to_string(), Some(sealed))
            } else {
                (
                    cfg.peer_api_key(&self.key, id)
                        .map_err(|e| GatewayError::Config(e.to_string()))?,
                    None,
                )
            };
            let new_admin_key = match req.admin_key.as_deref() {
                Some(raw) => {
                    let trimmed = raw.trim();
                    let next = if trimmed.is_empty() {
                        None
                    } else {
                        Some(
                            GatewayConfig::seal_peer_admin_key(&self.key, id, trimmed)
                                .map_err(|e| GatewayError::Config(e.to_string()))?,
                        )
                    };
                    rec.admin_key = next.clone();
                    Some(next)
                }
                None => None,
            };
            if req.proxy.is_some() {
                rec.proxy = req.proxy.clone().filter(|s| !s.trim().is_empty());
            }
            if let Some(ins) = req.allow_insecure_http {
                rec.allow_insecure_http = ins;
            }
            if let Some(en) = req.enabled {
                rec.enabled = en;
            }
            (rec, plain_secret, new_sealed, new_admin_key)
        };

        let mut probed_rt: Option<PeerRuntime> = None;
        if candidate_rec.enabled {
            let net_snap = self.network.load();
            let client = build_peer_http(&net_snap, &self.config().net, &candidate_rec)?;
            let mut rt = self.peers.runtime(id);
            match fetch_peer_catalog(
                self.instance_id(),
                &client,
                &candidate_rec.inference_url,
                &candidate_secret,
            )
            .await
            {
                Ok((catalog, latency)) => {
                    if catalog.instance_id == self.instance_id() {
                        return Err(GatewayError::Invalid(
                            "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                        ));
                    }
                    rt.instance_id = Some(catalog.instance_id.clone());
                    rt.health = PeerHealth::Online;
                    rt.latency_ms = Some(latency);
                    rt.last_error = None;
                    rt.catalog = Some(Arc::new(catalog));
                    rt.consecutive_failures = 0;
                }
                Err((health, err)) => {
                    if err.contains("federation_loop_detected") {
                        return Err(GatewayError::Invalid(
                            "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                        ));
                    }
                    rt.health = health;
                    rt.last_error = Some(err);
                    rt.consecutive_failures = rt.consecutive_failures.saturating_add(1);
                }
            }
            probed_rt = Some(rt);
        }

        let mut edit = self.begin_config_edit("peer.updated");
        let updated_rec = {
            let rec = edit
                .config
                .peers
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| GatewayError::NotFound(format!("远程服务器 {id}")))?;
            if let Some(name) = &req.name {
                rec.name = name.clone();
            }
            if let Some(zone) = req.zone {
                rec.zone = zone.as_str().to_string();
            }
            if req.env.is_some() {
                rec.env = req.env.clone().filter(|s| !s.trim().is_empty());
            }
            if let Some(url) = req.inference_url.as_deref() {
                rec.inference_url = url.trim().trim_end_matches('/').to_string();
            }
            if req.admin_url.is_some() {
                rec.admin_url = req
                    .admin_url
                    .as_deref()
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty());
            }
            if let Some(sealed) = &new_sealed_key {
                rec.api_key = sealed.clone();
            }
            if let Some(next_admin) = &new_admin_key {
                rec.admin_key = next_admin.clone();
            }
            if req.proxy.is_some() {
                rec.proxy = req.proxy.clone().filter(|s| !s.trim().is_empty());
            }
            if let Some(ins) = req.allow_insecure_http {
                rec.allow_insecure_http = ins;
            }
            if let Some(en) = req.enabled {
                rec.enabled = en;
            }
            rec.clone()
        };
        edit.commit()?;
        self.peers.invalidate_client(id);
        self.quota_cache.invalidate_remote(id);
        let rt = probed_rt.unwrap_or_else(PeerRuntime::disabled);
        self.peers.set_runtime(id, rt.clone());
        self.emit(
            "peer.state_changed",
            json!({"id": id, "health": rt.health, "latency_ms": rt.latency_ms}),
        );
        if rt.catalog.is_some() {
            self.emit("peer.catalog_changed", json!({"id": id}));
        }
        Ok(to_peer_info(&updated_rec, &rt))
    }

    pub(crate) fn remove_peer(&self, id: &str) -> Result<(), GatewayError> {
        let mut edit = self.begin_config_edit("peer.removed");
        let before = edit.config.peers.len();
        edit.config.peers.retain(|p| p.id != id);
        if edit.config.peers.len() == before {
            return Err(GatewayError::NotFound(format!("远程服务器 {id}")));
        }
        edit.commit()?;
        self.peers.remove(id);
        self.quota_cache.invalidate_remote(id);
        self.emit("peer.state_changed", json!({"id": id, "removed": true}));
        self.emit("peer.catalog_changed", json!({"id": id, "removed": true}));
        Ok(())
    }

    pub(crate) async fn probe_peer(&self, id: &str) -> Result<PeerInfo, GatewayError> {
        let (rec, secret) = self.peer_record_and_key(id)?;
        if !rec.enabled {
            let rt = PeerRuntime::disabled();
            self.peers.set_runtime(id, rt.clone());
            return Ok(to_peer_info(&rec, &rt));
        }
        let net_snap = self.network.load();
        let client = self
            .peers
            .get_or_build_client(&net_snap, &self.config().net, &rec)?;
        let mut next = self.peers.runtime(id);
        let prev_health = next.health;
        let prev_error = next.last_error.clone();
        let prev_instance_id = next.instance_id.clone();
        let commit_runtime = |rt: PeerRuntime| {
            if self.config().peers.iter().any(|p| p.id == id) {
                self.peers.set_runtime(id, rt);
                true
            } else {
                false
            }
        };
        match fetch_peer_catalog(self.instance_id(), &client, &rec.inference_url, &secret).await {
            Ok((catalog, latency)) => {
                if catalog.instance_id == self.instance_id() {
                    let msg = "federation_self_peer: 不能添加当前服务自身作为远程服务器";
                    next.health = PeerHealth::Unreachable;
                    next.last_error = Some(msg.into());
                    next.catalog = None;
                    commit_runtime(next);
                    return Err(GatewayError::Invalid(msg.into()));
                }
                let catalog_changed = next.catalog.as_deref() != Some(&catalog);
                next.instance_id = Some(catalog.instance_id.clone());
                next.health = PeerHealth::Online;
                next.latency_ms = Some(latency);
                next.last_error = None;
                next.catalog = Some(Arc::new(catalog));
                next.consecutive_failures = 0;
                let state_changed = prev_health != next.health
                    || prev_error != next.last_error
                    || prev_instance_id != next.instance_id;
                if commit_runtime(next.clone()) {
                    if state_changed {
                        self.emit(
                            "peer.state_changed",
                            json!({"id": id, "health": PeerHealth::Online, "latency_ms": latency}),
                        );
                    }
                    if catalog_changed {
                        self.emit("peer.catalog_changed", json!({"id": id}));
                    }
                }
            }
            Err((health, err)) => {
                if err.contains("federation_loop_detected") {
                    let msg = "federation_self_peer: 不能添加当前服务自身作为远程服务器";
                    next.health = PeerHealth::Unreachable;
                    next.last_error = Some(msg.into());
                    next.catalog = None;
                    commit_runtime(next);
                    return Err(GatewayError::Invalid(msg.into()));
                }
                next.health = health;
                next.last_error = Some(err);
                next.consecutive_failures = next.consecutive_failures.saturating_add(1);
                let state_changed = prev_health != next.health || prev_error != next.last_error;
                if commit_runtime(next.clone()) && state_changed {
                    self.emit(
                        "peer.state_changed",
                        json!({"id": id, "health": health, "error": next.last_error}),
                    );
                }
            }
        }
        Ok(to_peer_info(&rec, &next))
    }

    pub(crate) async fn probe_all_peers(&self) {
        let ids: Vec<String> = self
            .config()
            .peers
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.id.clone())
            .collect();
        futures_util::future::join_all(ids.iter().map(|id| self.probe_peer(id))).await;
    }
}

pub(crate) async fn peer_probe_loop(shared: Arc<Shared>) {
    let stop = super::shutdown_signal(Arc::clone(&shared));
    tokio::pin!(stop);
    let mut probe_now = true;

    loop {
        let notified = shared.peer_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let has_peers = shared.config().peers.iter().any(|p| p.enabled);
        if !has_peers {
            probe_now = true;
            tokio::select! {
                () = &mut stop => return,
                () = &mut notified => continue,
            }
        }

        if probe_now {
            probe_now = false;
            shared.probe_all_peers().await;
            continue;
        }

        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(Duration::from_secs(15)) => {
                if shared.config().peers.iter().any(|p| p.enabled) {
                    shared.probe_all_peers().await;
                }
            }
            () = &mut notified => {
                probe_now = true;
            }
        }
    }
}

type R<T> = Result<Json<T>, AdminError>;

pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match (method, segs) {
        ("GET", ["peers"]) => ok_admin(list_peers(req.shared()).await),
        ("POST", ["peers"]) => ok_admin(add_peer(req.shared(), try_dispatch!(req.json())).await),
        (_, ["peers"]) => DispatchMatch::MethodNotAllowed,
        ("PUT", ["peers", id]) => {
            ok_admin(update_peer(req.shared(), (*id).to_string(), try_dispatch!(req.json())).await)
        }
        ("DELETE", ["peers", id]) => ok_admin(remove_peer(req.shared(), (*id).to_string()).await),
        (_, ["peers", _]) => DispatchMatch::MethodNotAllowed,
        ("POST", ["peers", id, "probe"]) => {
            ok_admin(probe_peer(req.shared(), (*id).to_string()).await)
        }
        (_, ["peers", _, "probe"]) => DispatchMatch::MethodNotAllowed,
        _ => DispatchMatch::NotFound,
    }
}

async fn list_peers(s: Arc<Shared>) -> R<Vec<PeerInfo>> {
    Ok(Json(s.list_peers()))
}

async fn add_peer(s: Arc<Shared>, req: AddPeerRequest) -> R<PeerInfo> {
    Ok(Json(s.add_peer(req).await?))
}

async fn update_peer(s: Arc<Shared>, id: String, req: UpdatePeerRequest) -> R<PeerInfo> {
    Ok(Json(s.update_peer(&id, req).await?))
}

async fn remove_peer(s: Arc<Shared>, id: String) -> R<Value> {
    s.remove_peer(&id)?;
    Ok(Json(json!({"ok": true})))
}

async fn probe_peer(s: Arc<Shared>, id: String) -> R<PeerInfo> {
    Ok(Json(s.probe_peer(&id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn f4_fetch_peer_catalog_bounds_response_and_truncates_error_snippets() {
        let l1 = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let a1 = l1.local_addr().expect("addr");
        let s1 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = l1.accept().await {
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req).await;
                let pad_len = 5 * 1024 * 1024usize;
                let prefix =
                    br#"{"instance_id":"peer-1","version":"0.2.8","models":[],"mcp_tools":[]"#;
                let total = prefix.len() + pad_len + 1;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {total}\r\n\r\n"
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(prefix).await;
                let spaces = vec![b' '; 64 * 1024];
                let mut left = pad_len;
                while left > 0 {
                    let n = left.min(spaces.len());
                    if sock.write_all(&spaces[..n]).await.is_err() {
                        return;
                    }
                    left -= n;
                }
                let _ = sock.write_all(b"}").await;
            }
        });
        let tls =
            zenpie_x::tls::shared_client_config(zenpie_x::tls::RootPolicy::Empty).expect("tls");
        let client = zenpie_x::http::Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .build()
            .expect("client");
        let res = fetch_peer_catalog("self-1", &client, &format!("http://{a1}"), "fake-key").await;
        s1.abort();
        let (_, oversize_err) =
            res.expect_err("5 MiB peer catalog must be rejected by bounded reader");
        assert!(
            oversize_err.contains("超过大小上限"),
            "5 MiB peer catalog must fail at bounded reader size cap (not JSON parse), got: {oversize_err}"
        );

        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let a2 = l2.local_addr().expect("addr");
        let s2 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = l2.accept().await {
                let mut req = [0u8; 1024];
                let _ = sock.read(&mut req).await;
                let body = vec![b'E'; 64 * 1024];
                let hdr = format!(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            }
        });
        let (health, err_msg) =
            fetch_peer_catalog("self-1", &client, &format!("http://{a2}"), "fake-key")
                .await
                .expect_err("500 must return error");
        s2.abort();
        assert_eq!(health, PeerHealth::Degraded);
        assert!(
            err_msg.len() <= 1024,
            "peer error snippet must be truncated cleanly, got {} bytes",
            err_msg.len()
        );
    }
}
