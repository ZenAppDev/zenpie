//! 联邦对等节点 MCP 工具按服务维度拆分下发与路由索引映射。
//!
//! - 将每台在线对等节点的自有工具按 `service_id`（外部服务 `<server_id>` 或工具插件 `tool:<plugin_id>`）
//!   分组，以虚拟节点标识 `<peer_id>/<service_id>` 下发给 `Slot::Mcp` 插件，匹配本地拉平分配记录
//!   `peer:<peer_id>/<service_id>`；
//! - 若用户尚未为某个远端服务保存独立分配、但存在旧版已启用的整节点分配 `peer:<peer_id>`，
//!   自动沿用旧版 `<peer_id>` 标识，平滑兼容历史配置；
//! - `PeerToolIndex` 负责校验插件回传条目并将虚拟标识还原为真实 `peer_id`，防止越权转发。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use zenpie_api::{
    FederationCatalog, FederationMcpTool, NetworkZone, PeerHealth, federation_tool_service_id,
    resolved_federation_mcp_services,
};
use zenpie_decl::{Assignment, assignments_of};

use super::super::auth::Caller;
use crate::gateway::Shared;
use crate::gateway::mcp_servers::{MODULE as MCP_MODULE, find_mcp_plugin_id_readonly};

/// Peer 工具下发表：`(下发给插件的 peer_id, 对端工具名) → (真实 peer_id, 对端 Schema)`。
pub(super) type PeerToolIndex = BTreeMap<(String, String), (String, Option<Value>)>;

fn active_mcp_assignments(s: &Shared) -> Vec<Assignment> {
    let cfg = s.config();
    let Some(plugin_id) = find_mcp_plugin_id_readonly(s, &cfg) else {
        return Vec::new();
    };
    assignments_of(&cfg.settings(&plugin_id, MCP_MODULE))
}

fn service_label_map(cat: &FederationCatalog) -> BTreeMap<String, String> {
    resolved_federation_mcp_services(cat)
        .into_iter()
        .map(|svc| {
            let lbl = if svc.label.trim().is_empty() {
                svc.id.clone()
            } else {
                svc.label
            };
            (svc.id, lbl)
        })
        .collect()
}

fn group_tools_by_service<'a>(
    tools: &'a [FederationMcpTool],
) -> Vec<(String, Vec<&'a FederationMcpTool>)> {
    let mut groups: Vec<(String, Vec<&'a FederationMcpTool>)> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for tool in tools {
        let sid = federation_tool_service_id(tool);
        if sid.is_empty() {
            continue;
        }
        if let Some(&i) = index.get(&sid) {
            groups[i].1.push(tool);
        } else {
            let i = groups.len();
            groups.push((sid.clone(), vec![tool]));
            index.insert(sid, i);
        }
    }
    groups
}

pub(super) struct PeerServiceMeta<'a> {
    pub(super) id: &'a str,
    pub(super) name: &'a str,
    pub(super) zone: NetworkZone,
    pub(super) env: Option<&'a str>,
}

/// 纯函数：将单个对等节点的目录按服务拆分并写入 `ctx.peers` 列表与校验索引。
pub(super) fn push_peer_service_entries(
    meta: PeerServiceMeta<'_>,
    cat: &FederationCatalog,
    assignments: &[Assignment],
    list: &mut Vec<Value>,
    index: &mut PeerToolIndex,
) {
    let PeerServiceMeta {
        id: peer_id,
        name: peer_name,
        zone,
        env,
    } = meta;
    let legacy_peer_id = format!("peer:{peer_id}");
    let legacy_enabled = assignments
        .iter()
        .find(|a| a.id == legacy_peer_id)
        .is_some_and(|a| a.enabled);
    let explicit_ids: BTreeSet<&str> = assignments.iter().map(|a| a.id.as_str()).collect();
    let labels = service_label_map(cat);
    let display_peer = if peer_name.trim().is_empty() {
        peer_id
    } else {
        peer_name.trim()
    };

    let mut legacy_tools: Vec<Value> = Vec::new();
    for (svc_id, svc_tools) in group_tools_by_service(&cat.mcp_tools) {
        let scoped_assignment_id = format!("peer:{peer_id}/{svc_id}");
        let use_legacy = legacy_enabled && !explicit_ids.contains(scoped_assignment_id.as_str());
        if use_legacy {
            for t in svc_tools {
                index.insert(
                    (peer_id.to_string(), t.name.clone()),
                    (peer_id.to_string(), t.input_schema.clone()),
                );
                legacy_tools.push(json!({
                    "name": t.name,
                    "description": t.description,
                    "suggested_load_mode": t.suggested_load_mode,
                    "input_schema": t.input_schema,
                }));
            }
            continue;
        }

        let virtual_id = format!("{peer_id}/{svc_id}");
        let svc_label = labels.get(&svc_id).map(String::as_str).unwrap_or(&svc_id);
        let entry_name = if svc_label.is_empty() {
            display_peer.to_string()
        } else {
            format!("{display_peer} · {svc_label}")
        };
        let tools_json: Vec<Value> = svc_tools
            .into_iter()
            .map(|t| {
                index.insert(
                    (virtual_id.clone(), t.name.clone()),
                    (peer_id.to_string(), t.input_schema.clone()),
                );
                json!({
                    "name": t.name,
                    "description": t.description,
                    "suggested_load_mode": t.suggested_load_mode,
                    "input_schema": t.input_schema,
                })
            })
            .collect();
        if !tools_json.is_empty() {
            list.push(json!({
                "id": virtual_id,
                "name": entry_name,
                "zone": zone.as_str(),
                "env": env,
                "tools": tools_json,
            }));
        }
    }

    if !legacy_tools.is_empty() {
        list.push(json!({
            "id": peer_id,
            "name": display_peer,
            "zone": zone.as_str(),
            "env": env,
            "tools": legacy_tools,
        }));
    }
}

/// 组装 `ctx.peers`：只含已启用、在线（非 Unreachable）、且调用方安全域允许的对等节点的自有工具（按服务拉平）。
pub(super) fn peer_ctx(s: &Shared, caller: &Caller) -> (Value, PeerToolIndex) {
    let cfg = s.config();
    let catalogs = s.peers.catalogs();
    let assignments = active_mcp_assignments(s);
    let mut list = Vec::new();
    let mut index = PeerToolIndex::new();
    for peer in cfg.peers.iter().filter(|p| p.enabled) {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            continue;
        }
        let Some((health, cat)) = catalogs.get(&peer.id) else {
            continue;
        };
        // 单节点离线隔离：不可达节点的工具整体不下发，不阻塞其他节点
        if *health == PeerHealth::Unreachable || cat.mcp_tools.is_empty() {
            continue;
        }
        push_peer_service_entries(
            PeerServiceMeta {
                id: &peer.id,
                name: &peer.name,
                zone: pzone,
                env: peer.env.as_deref(),
            },
            cat,
            &assignments,
            &mut list,
            &mut index,
        );
    }
    (Value::Array(list), index)
}

#[cfg(test)]
mod tests {
    use zenpie_api::{FederationCatalog, FederationMcpService, FederationMcpTool, NetworkZone};
    use zenpie_decl::{Assignment, LoadMode, Targets};

    use super::{PeerServiceMeta, PeerToolIndex, push_peer_service_entries};

    fn sample_catalog() -> FederationCatalog {
        FederationCatalog {
            protocol_version: 1,
            instance_id: "inst_hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            env: None,
            revision: 1,
            capabilities: vec!["mcp".into()],
            models: Vec::new(),
            mcp_tools: vec![
                FederationMcpTool {
                    id: "context7::resolve-library-id".into(),
                    name: "context7__resolve-library-id".into(),
                    description: "[Context7] Resolve docs".into(),
                    suggested_load_mode: LoadMode::Static,
                    input_schema: Some(serde_json::json!({"type": "object"})),
                    service_id: Some("context7".into()),
                },
                FederationMcpTool {
                    id: "github::search_code".into(),
                    name: "github__search_code".into(),
                    description: "[GitHub] Search code".into(),
                    suggested_load_mode: LoadMode::Static,
                    input_schema: Some(serde_json::json!({"type": "object"})),
                    service_id: Some("github".into()),
                },
            ],
            mcp_services: vec![
                FederationMcpService {
                    id: "context7".into(),
                    label: "Context7".into(),
                    endpoint: Some("https://mcp.context7.com/mcp".into()),
                    tool_count: 1,
                    tools: Vec::new(),
                },
                FederationMcpService {
                    id: "github".into(),
                    label: "GitHub".into(),
                    endpoint: Some("https://api.githubcopilot.com/mcp".into()),
                    tool_count: 1,
                    tools: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn splits_peer_tools_into_per_service_virtual_entries_and_maps_back_to_real_peer() {
        let cat = sample_catalog();
        let mut list = Vec::new();
        let mut index = PeerToolIndex::new();
        push_peer_service_entries(
            PeerServiceMeta {
                id: "hk",
                name: "香港服务器",
                zone: NetworkZone::External,
                env: None,
            },
            &cat,
            &[],
            &mut list,
            &mut index,
        );

        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["id"], "hk/context7");
        assert_eq!(list[1]["id"], "hk/github");
        assert_eq!(
            index
                .get(&("hk/context7".into(), "context7__resolve-library-id".into()))
                .map(|(real, _)| real.as_str()),
            Some("hk")
        );
        assert_eq!(
            index
                .get(&("hk/github".into(), "github__search_code".into()))
                .map(|(real, _)| real.as_str()),
            Some("hk")
        );
    }

    #[test]
    fn legacy_whole_peer_assignment_applies_only_to_services_without_explicit_override() {
        let cat = sample_catalog();
        let assignments = vec![
            Assignment {
                id: "peer:hk".into(),
                label: "香港服务器".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
            Assignment {
                id: "peer:hk/github".into(),
                label: "GitHub".into(),
                enabled: false,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        ];
        let mut list = Vec::new();
        let mut index = PeerToolIndex::new();
        push_peer_service_entries(
            PeerServiceMeta {
                id: "hk",
                name: "香港服务器",
                zone: NetworkZone::External,
                env: None,
            },
            &cat,
            &assignments,
            &mut list,
            &mut index,
        );

        let ids: Vec<&str> = list.iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, ["hk/github", "hk"]);
        assert_eq!(
            index
                .get(&("hk".into(), "context7__resolve-library-id".into()))
                .map(|(real, _)| real.as_str()),
            Some("hk")
        );
        assert_eq!(
            index
                .get(&("hk/github".into(), "github__search_code".into()))
                .map(|(real, _)| real.as_str()),
            Some("hk")
        );
    }
}
