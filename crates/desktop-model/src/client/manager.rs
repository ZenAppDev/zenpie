








use std::collections::BTreeMap;
use std::time::Instant;

use zenpie_api::{LogEntry, NetworkZone, PeerInfo, PluginInfo, PoolStatus, RequestTrace, Status};

use super::{AdminClient, ClientError};


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAccessMode {
    
    Managed,
    
    InferenceOnly,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceConfig {
    
    pub id: String,
    
    pub name: String,
    
    pub zone: NetworkZone,
    
    pub env: Option<String>,
    
    pub inference_url: String,
    
    pub admin_url: Option<String>,
    
    pub is_local: bool,
}


#[derive(Debug, Clone)]
pub struct InstanceSnapshot {
    
    pub config: InstanceConfig,
    
    pub access: NodeAccessMode,
    
    pub online: bool,
    
    pub latency_ms: Option<u64>,
    
    pub status: Option<Status>,
    
    pub plugins: Vec<PluginInfo>,
    
    pub keypools: Vec<PoolStatus>,
    
    pub peers: Vec<PeerInfo>,
    
    pub logs: Vec<LogEntry>,
    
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


#[derive(Debug, Clone)]
pub struct NodeTrace {
    
    pub node_id: String,
    
    pub node_name: String,
    
    pub zone: NetworkZone,
    
    pub trace: RequestTrace,
}

#[derive(Debug, Clone)]
struct ManagedEntry {
    config: InstanceConfig,
    access: NodeAccessMode,
    client: Option<AdminClient>,
    snapshot: InstanceSnapshot,
}


#[derive(Debug, Default)]
pub struct InstanceManager {
    nodes: BTreeMap<String, ManagedEntry>,
}

impl InstanceManager {
    
    pub fn new() -> Self {
        Self::default()
    }

    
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

    
    pub fn unregister(&mut self, id: &str) -> bool {
        self.nodes.remove(id).is_some()
    }

    
    pub fn client(&self, id: &str) -> Option<&AdminClient> {
        self.nodes.get(id).and_then(|e| e.client.as_ref())
    }

    
    pub fn snapshot(&self, id: &str) -> Option<&InstanceSnapshot> {
        self.nodes.get(id).map(|e| &e.snapshot)
    }

    
    pub fn snapshots(&self) -> Vec<InstanceSnapshot> {
        self.nodes.values().map(|e| e.snapshot.clone()).collect()
    }

    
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
