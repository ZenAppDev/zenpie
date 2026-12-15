//! 多节点平等直连管理器（06-multi-instance-federation.md）。
//!
//! 桌面端与测试层通过 [`InstanceManager`] 并行直连本机与任意数量远端/内网 `zenpie` 管理面：
//! - **零黑盒**：每个已授权节点都持有独立 [`AdminClient`]，可平等查询并编辑其 `KeyPool`、插件、日志与 Peer；
//! - **只读推理节点降级**：未配置管理 Key 的节点以 [`NodeAccessMode::InferenceOnly`] 登记，
//!   仅展示在线态与可用能力摘要，不暴露写操作；
//! - **关联节点友好发现（默认不越界）**：汇总已管理节点上报的 `peers`，提醒用户哪些对等节点尚未纳入控制面直管，
//!   绝不自动直连或探测。

use std::collections::BTreeMap;
use std::time::Instant;

use zenpie_api::{LogEntry, NetworkZone, PeerInfo, PluginInfo, PoolStatus, RequestTrace, Status};

use super::{AdminClient, ClientError};

/// 节点在桌面端控制面中的访问权限形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAccessMode {
    /// 已配置该节点管理 Key，可零黑盒读写其全部管理面细节。
    Managed,
    /// 未配置管理 Key，仅作为推理对等节点参与数据面单跳汇聚与只读展示（06-multi-instance-federation.md）。
    InferenceOnly,
}

/// 登记在控制面中的一个对等节点配置（不含管理 Key 明文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceConfig {
    /// 本地展示与索引 ID（本机节点习惯为 `"local"`）。
    pub id: String,
    /// 节点名称。
    pub name: String,
    /// 安全域。
    pub zone: NetworkZone,
    /// 可选环境标签（如 `本机` / `公司` / `家里` / `远端云`）。
    pub env: Option<String>,
    /// 推理面地址。
    pub inference_url: String,
    /// 管理面地址（仅 `Managed` 节点存在）。
    pub admin_url: Option<String>,
    /// 是否为本机托管节点。
    pub is_local: bool,
}

/// 单个节点的最新完整管理面快照。
#[derive(Debug, Clone)]
pub struct InstanceSnapshot {
    /// 节点配置。
    pub config: InstanceConfig,
    /// 控制面访问模式。
    pub access: NodeAccessMode,
    /// 是否在线可达。
    pub online: bool,
    /// 最近管理面探活延迟（毫秒）。
    pub latency_ms: Option<u64>,
    /// 节点状态（含不可变 `instance_id`、`zone`、`revision`、`safe_mode`）。
    pub status: Option<Status>,
    /// 节点上全部已安装网关插件。
    pub plugins: Vec<PluginInfo>,
    /// 节点上全部 KeyPool 及每把 Key 的实时健康/冷却/401 状态。
    pub keypools: Vec<PoolStatus>,
    /// 该节点关联的 Peer 清单。
    pub peers: Vec<PeerInfo>,
    /// 最近脱敏日志。
    pub logs: Vec<LogEntry>,
    /// 最近错误信息（断线时不阻断其他节点）。
    pub error: Option<String>,
}

impl InstanceSnapshot {
    fn offline(config: InstanceConfig, access: NodeAccessMode, err: Option<String>) -> Self {
        Self {
            config,
            access,
            online: false,
            latency_ms: None,
            status: None,
            plugins: Vec::new(),
            keypools: Vec::new(),
            peers: Vec::new(),
            logs: Vec::new(),
            error: err,
        }
    }
}

/// 某个受管节点上与同一 `X-Zenpie-Request-Id` 关联的追踪记录。
#[derive(Debug, Clone)]
pub struct NodeTrace {
    /// 节点在桌面端的 ID。
    pub node_id: String,
    /// 节点展示名。
    pub node_name: String,
    /// 节点安全域。
    pub zone: NetworkZone,
    /// 该节点上的追踪记录。
    pub trace: RequestTrace,
}

/// 由已连接节点上报、但尚未纳入桌面端控制面直管的对等节点提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPeerHint {
    /// 发现来源节点 ID。
    pub via_node_id: String,
    /// 对等节点别名。
    pub peer_id: String,
    /// 展示名。
    pub name: String,
    /// 安全域。
    pub zone: NetworkZone,
    /// 环境标签。
    pub env: Option<String>,
    /// 推理面 URL。
    pub inference_url: String,
    /// 对端可选管理面 URL 提示。
    pub admin_url: Option<String>,
}

#[derive(Debug, Clone)]
struct ManagedEntry {
    config: InstanceConfig,
    access: NodeAccessMode,
    client: Option<AdminClient>,
    snapshot: InstanceSnapshot,
}

/// 多节点平等直连管理器。
#[derive(Debug, Default)]
pub struct InstanceManager {
    nodes: BTreeMap<String, ManagedEntry>,
}

impl InstanceManager {
    /// 创建空管理器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个拥有管理 Key 的可管理节点。
    pub fn register_managed(&mut self, config: InstanceConfig, client: AdminClient) {
        let id = config.id.clone();
        let snap = InstanceSnapshot::offline(config.clone(), NodeAccessMode::Managed, None);
        self.nodes.insert(
            id,
            ManagedEntry {
                config,
                access: NodeAccessMode::Managed,
                client: Some(client),
                snapshot: snap,
            },
        );
    }

    /// 登记一个仅推理（无管理 Key）的只读节点（06-multi-instance-federation.md 优雅降级）。
    pub fn register_inference_only(&mut self, config: InstanceConfig) {
        let id = config.id.clone();
        let snap = InstanceSnapshot::offline(
            config.clone(),
            NodeAccessMode::InferenceOnly,
            Some("未填写管理密钥，当前仅可调用模型（只读）".into()),
        );
        self.nodes.insert(
            id,
            ManagedEntry {
                config,
                access: NodeAccessMode::InferenceOnly,
                client: None,
                snapshot: snap,
            },
        );
    }

    /// 移除已登记节点。
    pub fn unregister(&mut self, id: &str) -> bool {
        self.nodes.remove(id).is_some()
    }

    /// 获取某个节点的管理面客户端（只读节点返回 `None`）。
    pub fn client(&self, id: &str) -> Option<&AdminClient> {
        self.nodes.get(id).and_then(|e| e.client.as_ref())
    }

    /// 读取某个节点的最新快照。
    pub fn snapshot(&self, id: &str) -> Option<&InstanceSnapshot> {
        self.nodes.get(id).map(|e| &e.snapshot)
    }

    /// 返回全部节点快照列表（按 id 排序）。
    pub fn snapshots(&self) -> Vec<InstanceSnapshot> {
        self.nodes.values().map(|e| e.snapshot.clone()).collect()
    }

    /// 刷新单个节点的实时状态、插件、KeyPool、Peer 与日志（断线时降级为离线快照，不抛错阻断全局）。
    pub async fn refresh_node(&mut self, id: &str) -> Result<InstanceSnapshot, ClientError> {
        let (cfg, access, client) = match self.nodes.get(id) {
            Some(entry) => (entry.config.clone(), entry.access, entry.client.clone()),
            None => {
                return Err(ClientError::Api {
                    status: 404,
                    code: "not_found".into(),
                    message: format!("节点 {id} 未登记"),
                });
            }
        };
        let Some(client) = client else {
            let snap = InstanceSnapshot::offline(
                cfg,
                access,
                Some("未填写管理密钥，当前仅可调用模型（只读）".into()),
            );
            if let Some(e) = self.nodes.get_mut(id) {
                e.snapshot = snap.clone();
            }
            return Ok(snap);
        };

        let snap = fetch_node_snapshot(cfg, access, client).await;
        if let Some(entry) = self.nodes.get_mut(id) {
            entry.snapshot = snap.clone();
        }
        Ok(snap)
    }

    /// 并发刷新所有已登记节点（互不阻塞）。
    pub async fn refresh_all(&mut self) -> Vec<InstanceSnapshot> {
        let mut set = tokio::task::JoinSet::new();
        for (id, entry) in &self.nodes {
            let id = id.clone();
            let cfg = entry.config.clone();
            let access = entry.access;
            let client = entry.client.clone();
            set.spawn(async move {
                let snap = match client {
                    Some(c) => fetch_node_snapshot(cfg, access, c).await,
                    None => InstanceSnapshot::offline(
                        cfg,
                        access,
                        Some("未填写管理密钥，当前仅可调用模型（只读）".into()),
                    ),
                };
                (id, snap)
            });
        }
        while let Some(res) = set.join_next().await {
            if let Ok((id, snap)) = res
                && let Some(entry) = self.nodes.get_mut(&id)
            {
                entry.snapshot = snap;
            }
        }
        self.snapshots()
    }

    /// 在全部受管节点上按 `request_id` 查询追踪记录（只读推理节点与离线节点跳过，不阻断其他节点）。
    ///
    /// 结果按调用链排序：入口节点（`via` 为空）在前，经它单跳转发到的节点随后（06-multi-instance-federation.md）。
    pub async fn trace_request(&self, request_id: &str) -> Vec<NodeTrace> {
        let mut out = Vec::new();
        for entry in self.nodes.values() {
            let Some(client) = &entry.client else {
                continue;
            };
            let Ok(traces) = client.requests(Some(request_id), 20).await else {
                continue;
            };
            out.extend(traces.into_iter().map(|trace| NodeTrace {
                node_id: entry.config.id.clone(),
                node_name: entry.config.name.clone(),
                zone: entry.config.zone,
                trace,
            }));
        }
        out.sort_by_key(|t| {
            (
                !t.trace.via.is_empty(),
                t.trace.via.len(),
                t.trace.started_at_ms,
            )
        });
        out
    }

    /// 汇总已连接节点关联的、但尚未登记进桌面端直管列表的对等节点（遵守「默认不越界」：仅提示，不自动连接）。
    pub fn discovered_unmanaged_peers(&self) -> Vec<DiscoveredPeerHint> {
        let known_instances: std::collections::BTreeSet<&str> = self
            .nodes
            .values()
            .filter_map(|e| e.snapshot.status.as_ref().map(|s| s.instance_id.as_str()))
            .filter(|id| !id.is_empty())
            .collect();
        let known_urls: std::collections::BTreeSet<&str> = self
            .nodes
            .values()
            .map(|e| e.config.inference_url.trim_end_matches('/'))
            .collect();

        let mut out = Vec::new();
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for (node_id, entry) in &self.nodes {
            for peer in &entry.snapshot.peers {
                let norm_url = peer.inference_url.trim_end_matches('/');
                let already_known = known_urls.contains(norm_url)
                    || peer
                        .instance_id
                        .as_deref()
                        .is_some_and(|iid| known_instances.contains(iid));
                if already_known || !seen.insert(norm_url) {
                    continue;
                }
                out.push(DiscoveredPeerHint {
                    via_node_id: node_id.clone(),
                    peer_id: peer.id.clone(),
                    name: peer.name.clone(),
                    zone: peer.zone,
                    env: peer.env.clone(),
                    inference_url: peer.inference_url.clone(),
                    admin_url: peer.admin_url.clone(),
                });
            }
        }
        out
    }
}

async fn fetch_node_snapshot(
    cfg: InstanceConfig,
    access: NodeAccessMode,
    client: AdminClient,
) -> InstanceSnapshot {
    let t0 = Instant::now();
    match client.status().await {
        Ok(status) => {
            let latency_ms = t0.elapsed().as_millis() as u64;
            let (plugins, keypools, peers, logs) = tokio::join!(
                client.plugins(),
                client.keypools(),
                client.peers(),
                client.logs(),
            );
            InstanceSnapshot {
                config: cfg,
                access,
                online: true,
                latency_ms: Some(latency_ms),
                status: Some(status),
                plugins: plugins.unwrap_or_default(),
                keypools: keypools.unwrap_or_default(),
                peers: peers.unwrap_or_default(),
                logs: logs.unwrap_or_default(),
                error: None,
            }
        }
        Err(e) => InstanceSnapshot::offline(cfg, access, Some(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inference_only_node_degrades_gracefully_without_admin_client() {
        let mut mgr = InstanceManager::new();
        mgr.register_inference_only(InstanceConfig {
            id: "partner-node".into(),
            name: "只读推理节点".into(),
            zone: NetworkZone::External,
            env: Some("伙伴节点".into()),
            inference_url: "https://partner.example.com".into(),
            admin_url: None,
            is_local: false,
        });
        assert!(mgr.client("partner-node").is_none());
        let snap = mgr.snapshot("partner-node").expect("snap");
        assert_eq!(snap.access, NodeAccessMode::InferenceOnly);
        assert!(snap.error.as_deref().is_some_and(|m| m.contains("只读")));
    }
}
