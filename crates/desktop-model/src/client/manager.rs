use std::collections::BTreeMap;

use zenpie_api::{NetworkZone, RequestTrace};

use super::AdminClient;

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
pub struct NodeTrace {
    pub node_id: String,
    pub node_name: String,
    pub zone: NetworkZone,
    pub trace: RequestTrace,
}

#[derive(Debug, Clone)]
struct ManagedEntry {
    config: InstanceConfig,
    client: AdminClient,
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
        self.nodes.insert(id, ManagedEntry { config, client });
    }

    pub async fn trace_request(&self, request_id: &str) -> Vec<NodeTrace> {
        let mut out = Vec::new();
        for entry in self.nodes.values() {
            let Ok(traces) = entry.client.requests(Some(request_id), 20).await else {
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
