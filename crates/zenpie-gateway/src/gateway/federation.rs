//! 多实例对等联邦管理器（ 06-multi-instance-federation.md
//!
//! 核心职责：
//! - 不可变节点身份 `instance_id` 持久化（`<data-dir>/instance.json`）；
//! - 维护每个对等节点的独立纯 Rust `reqwest` 客户端（支持每节点独立代理与企业自签 CA）；
//! - 维护 Peer 可达性健康状态机（`Online` / `Degraded` / `Unreachable`）与自有目录镜像；
//! - 注册/探测时强制握手校验 `instance_id != self.instance_id`（拒绝自连 `federation_self_peer`），
//!   同时允许双向互联（`A ↔ B` 天然无环，因为协议只导出自有能力且单跳止步）；
//! - 提供管理面 `/api/v1/peers*` 路由与后台按需轻探活（无 Peer 时零开销）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, FederationCatalog, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest,
    federation_headers, paths,
};
use zenpie_core::config::{GatewayConfig, PeerRecord, validate_peer_url};
use zenpie_core::crypto::generate_secret;

use super::admin::AdminError;
use super::{GatewayError, Shared};

/// 持久化在 `<data-dir>/instance.json` 的不可变节点身份。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstanceIdentity {
    instance_id: String,
}

/// 读取或首次生成不可变 `instance_id`（`inst_<20chars>`），并同步到 `gateway.json` 与 `instance.json`。
pub(crate) fn load_or_create_instance_id(
    data_dir: &Path,
    cfg: &mut GatewayConfig,
) -> Result<String, GatewayError> {
    let path = data_dir.join("instance.json");
    if let Ok(raw) = std::fs::read(&path)
        && let Ok(parsed) = serde_json::from_slice::<InstanceIdentity>(&raw)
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
    let bytes = serde_json::to_vec_pretty(&InstanceIdentity {
        instance_id: id.clone(),
    })
    .map_err(|e| GatewayError::Config(e.to_string()))?;
    zenpie_x::atomic_write(&path, &bytes).map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(id)
}

/// 校验 Peer 别名合法性（小写字母、数字、`-` / `_`，且不能是保留字 `local`）。
pub(crate) fn valid_peer_id(id: &str) -> bool {
    !id.is_empty()
        && id != "local"
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// 单个对等节点的运行态缓存。
#[derive(Debug, Clone)]
pub(crate) struct PeerRuntime {
    pub(crate) instance_id: Option<String>,
    pub(crate) health: PeerHealth,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) last_error: Option<String>,
    pub(crate) catalog: Option<FederationCatalog>,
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
    /// 已停用节点对应的明确不可达运行态。
    fn disabled() -> Self {
        Self {
            health: PeerHealth::Unreachable,
            ..Self::default()
        }
    }
}

/// 节点运行态集合（按 `peer_id` 索引），同时缓存每节点的长连接 `reqwest::Client`。
#[derive(Debug, Default)]
pub(crate) struct PeerManager {
    states: Mutex<BTreeMap<String, PeerRuntime>>,
    clients: Mutex<BTreeMap<String, Arc<reqwest::Client>>>,
}

impl PeerManager {
    fn lock_states(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, PeerRuntime>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_clients(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<reqwest::Client>>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 读取某个 Peer 的运行态快照。
    pub(crate) fn runtime(&self, id: &str) -> PeerRuntime {
        self.lock_states().get(id).cloned().unwrap_or_default()
    }

    /// 写入运行态。
    pub(crate) fn set_runtime(&self, id: &str, rt: PeerRuntime) {
        self.lock_states().insert(id.to_string(), rt);
    }

    /// 移除已解绑的 Peer 运行态及其 HTTP 连接池缓存。
    pub(crate) fn remove(&self, id: &str) {
        self.lock_states().remove(id);
        self.lock_clients().remove(id);
    }

    /// 获取或按需构建指定 Peer 的缓存 `reqwest::Client`（复用 TLS 与 TCP 连接池）。
    pub(crate) fn get_or_build_client(
        &self,
        dirs: &zenpie_x::dirs::Dirs,
        global: &zenpie_core::config::NetSettings,
        peer: &PeerRecord,
    ) -> Result<Arc<reqwest::Client>, GatewayError> {
        if let Some(cached) = self.lock_clients().get(&peer.id).cloned() {
            return Ok(cached);
        }
        let built = Arc::new(build_peer_http(dirs, global, peer)?);
        let mut clients = self.lock_clients();
        Ok(Arc::clone(
            clients
                .entry(peer.id.clone())
                .or_insert_with(|| Arc::clone(&built)),
        ))
    }

    /// 失效单个 Peer 的缓存客户端（修改 Peer 代理/证书/地址时调用）。
    pub(crate) fn invalidate_client(&self, id: &str) {
        self.lock_clients().remove(id);
    }

    /// 清空全部 Peer 客户端缓存（全局网络代理配置热更新时调用）。
    pub(crate) fn clear_http_clients(&self) {
        self.lock_clients().clear();
    }

    /// 标记一次业务调用的结果（实时驱动健康态迁移）。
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
    }

    /// 在持锁作用域内只读访问单个 Peer 的缓存目录，避免热路径整表克隆所有对等节点目录。
    pub(crate) fn with_peer_catalog<R>(
        &self,
        id: &str,
        f: impl FnOnce(Option<&FederationCatalog>) -> R,
    ) -> R {
        let states = self.lock_states();
        f(states.get(id).and_then(|rt| rt.catalog.as_ref()))
    }

    /// 列出所有已知 Peer 的缓存目录。
    pub(crate) fn catalogs(&self) -> BTreeMap<String, (PeerHealth, FederationCatalog)> {
        self.lock_states()
            .iter()
            .filter_map(|(id, rt)| rt.catalog.clone().map(|c| (id.clone(), (rt.health, c))))
            .collect()
    }
}

fn is_loopback_peer_url(raw_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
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

/// 为单个 Peer 构造独立纯 Rust `reqwest::Client`（支持独立代理与企业 CA，零 C 编译）。
///
/// 当 `peer.proxy` 为 `None` 或 `"inherit"` 时：
/// - 若目标 `peer.inference_url` 为本机回环地址，则强制直连以防误走外部代理；
/// - 否则遵循本机 `<config>/network.toml`（含系统代理与自定义代理），并在未配置自定义代理时回退旧版 `gateway.json` `net.proxy`。
/// - 统一经 `plugin_http_client(..., true)` 挂载 `OutboundDns`，拦截 DNS 重绑定到 `169.254.0.0/16` 云元数据地址。
pub(crate) fn build_peer_http(
    dirs: &zenpie_x::dirs::Dirs,
    global: &zenpie_core::config::NetSettings,
    peer: &PeerRecord,
) -> Result<reqwest::Client, GatewayError> {
    let (proxy, no_proxy, network) = match peer.proxy.as_deref().map(str::trim) {
        Some("direct") => (None, true, None),
        Some(p) if !p.is_empty() && p != "inherit" => (Some(p.to_string()), false, None),
        _ if is_loopback_peer_url(&peer.inference_url) => (None, true, None),
        _ => {
            let net_file = zenpie_x::proxy::load_network_config_if_exists(dirs)
                .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?;
            (global.proxy.clone(), false, net_file)
        }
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
        .as_ref()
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

/// 探活并拉取对端 `GET /v1/federation/catalog`（不更新配置，仅返回探测结果）。
async fn fetch_peer_catalog(
    self_instance_id: &str,
    client: &reqwest::Client,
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
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| (PeerHealth::Degraded, format!("读取目录失败：{e}")))?;
    if !status.is_success() {
        let health = if status.is_server_error() || status.as_u16() == 429 {
            PeerHealth::Degraded
        } else {
            PeerHealth::Unreachable
        };
        let msg = String::from_utf8_lossy(&bytes);
        return Err((health, format!("HTTP {}: {}", status.as_u16(), msg.trim())));
    }
    let catalog: FederationCatalog = serde_json::from_slice(&bytes).map_err(|e| {
        (
            PeerHealth::Degraded,
            format!("远程服务器返回的模型与工具列表格式错误：{e}"),
        )
    })?;
    Ok((catalog, latency))
}

impl Shared {
    /// 列出全部已关联的对等节点及其实时状态。
    pub fn list_peers(&self) -> Vec<PeerInfo> {
        let cfg = self.config();
        cfg.peers
            .iter()
            .map(|rec| {
                let rt = self.peers.runtime(&rec.id);
                to_peer_info(rec, &rt)
            })
            .collect()
    }

    /// 查找某个已启用的 Peer 记录并解密其推理 API Key。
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
        let secret = cfg
            .peer_api_key(&self.key, peer_id)
            .map_err(|e| GatewayError::Config(e.to_string()))?;
        Ok((rec, secret))
    }

    /// 添加对等节点：校验地址与传输安全、握手防自连（`federation_self_peer`）、`enc:v1:` 加密保存推理 Key。
    pub async fn add_peer(&self, req: AddPeerRequest) -> Result<PeerInfo, GatewayError> {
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
            proxy: req.proxy.filter(|p| !p.trim().is_empty()),
            extra_roots: req.extra_roots.into_iter().map(PathBuf::from).collect(),
            allow_insecure_http: req.allow_insecure_http,
            enabled: req.enabled,
        };
        let client = build_peer_http(&self.dirs, &self.config().net, &record)?;

        // 握手探测：若对端可达且返回自身 instance_id，直接拒绝 `federation_self_peer`（06-multi-instance-federation.md）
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
                    rt.catalog = Some(catalog);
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

        self.mutate_config("peer.added", |cfg| {
            if cfg.peers.iter().any(|p| p.id == id) {
                return Err(GatewayError::Invalid(format!("远程服务器 `{id}` 已存在")));
            }
            cfg.peers.push(record.clone());
            Ok(())
        })?;
        self.peers.set_runtime(&id, rt.clone());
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

    /// 修改对等节点配置。
    pub async fn update_peer(
        &self,
        id: &str,
        req: UpdatePeerRequest,
    ) -> Result<PeerInfo, GatewayError> {
        let (candidate_rec, candidate_secret) = {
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
            let plain_secret = if let Some(secret) = req
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                rec.api_key = GatewayConfig::seal_peer_api_key(&self.key, id, secret)
                    .map_err(|e| GatewayError::Config(e.to_string()))?;
                secret.to_string()
            } else {
                cfg.peer_api_key(&self.key, id)
                    .map_err(|e| GatewayError::Config(e.to_string()))?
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
            (rec, plain_secret)
        };

        // 启用态先握手探测，阻断自连（`federation_self_peer`）后再落盘配置，避免脏 URL 写入 `gateway.json`
        let mut probed_rt: Option<PeerRuntime> = None;
        if candidate_rec.enabled {
            let client = build_peer_http(&self.dirs, &self.config().net, &candidate_rec)?;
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
                    rt.catalog = Some(catalog);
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

        self.mutate_config("peer.updated", |cfg| {
            let rec = cfg
                .peers
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| GatewayError::NotFound(format!("远程服务器 {id}")))?;
            *rec = candidate_rec.clone();
            Ok(())
        })?;
        self.peers.invalidate_client(id);
        let rt = probed_rt.unwrap_or_else(PeerRuntime::disabled);
        self.peers.set_runtime(id, rt.clone());
        self.emit(
            "peer.state_changed",
            json!({"id": id, "health": rt.health, "latency_ms": rt.latency_ms}),
        );
        if rt.catalog.is_some() {
            self.emit("peer.catalog_changed", json!({"id": id}));
        }
        Ok(to_peer_info(&candidate_rec, &rt))
    }

    /// 彻底解绑并移除一个对等节点。
    pub fn remove_peer(&self, id: &str) -> Result<(), GatewayError> {
        self.mutate_config("peer.removed", |cfg| {
            let before = cfg.peers.len();
            cfg.peers.retain(|p| p.id != id);
            if cfg.peers.len() == before {
                return Err(GatewayError::NotFound(format!("远程服务器 {id}")));
            }
            Ok(())
        })?;
        self.peers.remove(id);
        self.emit("peer.state_changed", json!({"id": id, "removed": true}));
        self.emit("peer.catalog_changed", json!({"id": id, "removed": true}));
        Ok(())
    }

    /// 立即探活指定对等节点并刷新其自有目录。
    pub async fn probe_peer(&self, id: &str) -> Result<PeerInfo, GatewayError> {
        let (rec, secret) = self.peer_record_and_key(id)?;
        if !rec.enabled {
            let rt = PeerRuntime::disabled();
            self.peers.set_runtime(id, rt.clone());
            return Ok(to_peer_info(&rec, &rt));
        }
        let client = self
            .peers
            .get_or_build_client(&self.dirs, &self.config().net, &rec)?;
        let prev = self.peers.runtime(id);
        let mut next = prev.clone();
        match fetch_peer_catalog(self.instance_id(), &client, &rec.inference_url, &secret).await {
            Ok((catalog, latency)) => {
                if catalog.instance_id == self.instance_id() {
                    return Err(GatewayError::Invalid(
                        "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                    ));
                }
                let catalog_changed = next.catalog.as_ref() != Some(&catalog);
                next.instance_id = Some(catalog.instance_id.clone());
                next.health = PeerHealth::Online;
                next.latency_ms = Some(latency);
                next.last_error = None;
                next.catalog = Some(catalog);
                next.consecutive_failures = 0;
                self.peers.set_runtime(id, next.clone());
                self.emit(
                    "peer.state_changed",
                    json!({"id": id, "health": PeerHealth::Online, "latency_ms": latency}),
                );
                if catalog_changed {
                    self.emit("peer.catalog_changed", json!({"id": id}));
                }
            }
            Err((health, err)) => {
                if err.contains("federation_loop_detected") {
                    return Err(GatewayError::Invalid(
                        "federation_self_peer: 不能添加当前服务自身作为远程服务器".into(),
                    ));
                }
                next.health = health;
                next.last_error = Some(err);
                next.consecutive_failures = next.consecutive_failures.saturating_add(1);
                self.peers.set_runtime(id, next.clone());
                self.emit(
                    "peer.state_changed",
                    json!({"id": id, "health": health, "error": next.last_error}),
                );
            }
        }
        Ok(to_peer_info(&rec, &next))
    }

    /// 并发探活所有已启用的对等节点（启动期与后台轻量恢复循环调用；无 Peer 时零开销）。
    pub async fn probe_all_peers(&self) {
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

/// 后台对等节点探活循环：无已启用 Peer 时纯事件挂起（零轮询、零网络请求），
/// 存在已启用远程 Peer 时维持低频外部健康探测并通过专用 `peer_wake` 响应对等配置变更与云端同步导入。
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
            // 无对等节点：纯事件挂起，绝不定时空转轮询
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

// ------------------------------------------------------------------ 管理面 /api/v1/peers 路由

type R<T> = Result<Json<T>, AdminError>;

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::PEERS, get(list_peers).post(add_peer))
        .route(
            "/api/v1/peers/{id}",
            axum::routing::put(update_peer).delete(remove_peer),
        )
        .route("/api/v1/peers/{id}/probe", post(probe_peer))
}

async fn list_peers(State(s): State<Arc<Shared>>) -> R<Vec<PeerInfo>> {
    Ok(Json(s.list_peers()))
}

async fn add_peer(State(s): State<Arc<Shared>>, Json(req): Json<AddPeerRequest>) -> R<PeerInfo> {
    Ok(Json(s.add_peer(req).await?))
}

async fn update_peer(
    State(s): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    Json(req): Json<UpdatePeerRequest>,
) -> R<PeerInfo> {
    Ok(Json(s.update_peer(&id, req).await?))
}

async fn remove_peer(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<Value> {
    s.remove_peer(&id)?;
    Ok(Json(json!({"ok": true})))
}

async fn probe_peer(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<String>) -> R<PeerInfo> {
    Ok(Json(s.probe_peer(&id).await?))
}

#[cfg(test)]
mod tests {
    use super::is_loopback_peer_url;

    #[test]
    fn detects_loopback_peer_urls_accurately() {
        for url in [
            "http://127.0.0.1:3625",
            "http://127.0.0.2:3625/v1",
            "http://localhost:3625",
            "https://LOCALHOST.:3625",
            "http://[::1]:3625",
        ] {
            assert!(is_loopback_peer_url(url), "expected loopback: {url}");
        }
        for url in [
            "https://corp-peer.internal:3625",
            "http://10.0.0.5:3625",
            "http://192.168.1.10:3625",
            "not-a-url",
        ] {
            assert!(!is_loopback_peer_url(url), "expected non-loopback: {url}");
        }
    }

    #[test]
    fn to_peer_info_exposes_cached_catalog_models() {
        use super::{PeerRuntime, to_peer_info};
        use zenpie_api::{FederationCatalog, FederationModel, NetworkZone, PeerHealth};
        use zenpie_core::config::PeerRecord;

        let rec = PeerRecord {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: "external".into(),
            env: None,
            inference_url: "https://hk.example.com".into(),
            admin_url: None,
            api_key: String::new(),
            proxy: None,
            extra_roots: Vec::new(),
            allow_insecure_http: false,
            enabled: true,
        };
        let rt = PeerRuntime {
            health: PeerHealth::Online,
            latency_ms: Some(18),
            last_error: None,
            consecutive_failures: 0,
            instance_id: Some("inst_hk".into()),
            catalog: Some(FederationCatalog {
                protocol_version: 1,
                instance_id: "inst_hk".into(),
                name: "香港服务器".into(),
                zone: NetworkZone::External,
                env: None,
                revision: 4,
                capabilities: vec!["inference".into()],
                models: vec![
                    FederationModel {
                        id: "gpt-5".into(),
                        protocols: vec!["openai_chat".into(), "openai_responses".into()],
                        health: "healthy".into(),
                        upstream_summary: None,
                        ..Default::default()
                    },
                    FederationModel {
                        id: "claude-sonnet-4".into(),
                        protocols: vec!["anthropic".into()],
                        health: "degraded".into(),
                        upstream_summary: Some("2/3 Key 正常".into()),
                        ..Default::default()
                    },
                ],
                mcp_tools: vec![zenpie_api::FederationMcpTool {
                    id: "context7::resolve-library-id".into(),
                    name: "context7__resolve-library-id".into(),
                    description: "[Context7] Resolve library docs".into(),
                    suggested_load_mode: zenpie_decl::LoadMode::Static,
                    input_schema: None,
                    service_id: Some("context7".into()),
                }],
                mcp_services: Vec::new(),
            }),
        };

        let info = to_peer_info(&rec, &rt);
        assert_eq!(info.model_count, 2);
        assert_eq!(info.models.len(), 2);
        assert_eq!(info.models[0].id, "gpt-5");
        assert_eq!(info.models[1].id, "claude-sonnet-4");
        assert_eq!(info.models[1].health, "degraded");
        assert_eq!(info.mcp_tool_count, 1);
        assert_eq!(info.mcp_services.len(), 1);
        assert_eq!(info.mcp_services[0].id, "context7");
        assert_eq!(info.mcp_services[0].label, "Context7");
        assert_eq!(info.mcp_services[0].tool_count, 1);
        assert_eq!(info.mcp_services[0].tools.len(), 1);
        assert_eq!(info.mcp_services[0].tools[0].name, "resolve-library-id");
    }

    #[test]
    fn unprobed_enabled_peer_defaults_to_probing_while_disabled_is_unreachable() {
        use super::{PeerRuntime, to_peer_info};
        use zenpie_api::PeerHealth;
        use zenpie_core::config::PeerRecord;

        let enabled_rec = PeerRecord {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: "external".into(),
            env: None,
            inference_url: "https://hk.example.com".into(),
            admin_url: None,
            api_key: String::new(),
            proxy: None,
            extra_roots: Vec::new(),
            allow_insecure_http: false,
            enabled: true,
        };
        let default_rt = PeerRuntime::default();
        assert_eq!(default_rt.health, PeerHealth::Probing);
        assert_eq!(
            to_peer_info(&enabled_rec, &default_rt).health,
            PeerHealth::Probing
        );

        let disabled_rec = PeerRecord {
            enabled: false,
            ..enabled_rec
        };
        assert_eq!(
            to_peer_info(&disabled_rec, &default_rt).health,
            PeerHealth::Unreachable
        );
    }
}
