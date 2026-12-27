use std::collections::{BTreeMap, BTreeSet};

use zenpie_api::{
    FederationCatalog, FederationMcpTool, NetworkZone, PeerHealth, federation_tool_service_id,
    resolved_federation_mcp_services,
};
use zenpie_decl::{Assignment, assignments_of};
use zenpie_x::json::{Value, json};

use super::super::auth::Caller;
use crate::gateway::Shared;
use crate::gateway::mcp_servers::{MODULE as MCP_MODULE, find_mcp_plugin_id_readonly};

pub(super) type PeerToolIndex = BTreeMap<(String, String), (String, Option<Value>)>;

fn active_mcp_assignments(s: &Shared) -> Vec<Assignment> {
    let cfg = s.config();
    find_mcp_plugin_id_readonly(s, &cfg)
        .map(|pid| assignments_of(&cfg.settings(&pid, MCP_MODULE)))
        .unwrap_or_default()
}

fn tool_entry_json(
    t: &FederationMcpTool,
    peer_id: &str,
    key_id: &str,
    index: &mut PeerToolIndex,
) -> Value {
    index.insert(
        (key_id.to_string(), t.name.clone()),
        (peer_id.to_string(), t.input_schema.clone()),
    );
    json!({
        "name": t.name,
        "description": t.description,
        "suggested_load_mode": t.suggested_load_mode,
        "input_schema": t.input_schema,
    })
}

fn push_peer_service_entries(
    peer: (&str, &str, NetworkZone, Option<&str>),
    cat: &FederationCatalog,
    assignments: &[Assignment],
    list: &mut Vec<Value>,
    index: &mut PeerToolIndex,
) {
    let (peer_id, peer_name, zone, env) = peer;
    let legacy_peer_id = format!("peer:{peer_id}");
    let legacy_enabled = assignments
        .iter()
        .find(|a| a.id == legacy_peer_id)
        .is_some_and(|a| a.enabled);
    let explicit_ids: BTreeSet<&str> = assignments.iter().map(|a| a.id.as_str()).collect();
    let labels: BTreeMap<String, String> = resolved_federation_mcp_services(cat)
        .into_iter()
        .map(|svc| {
            let lbl = if svc.label.trim().is_empty() {
                svc.id.clone()
            } else {
                svc.label
            };
            (svc.id, lbl)
        })
        .collect();
    let display_peer = if peer_name.trim().is_empty() {
        peer_id
    } else {
        peer_name.trim()
    };

    let mut groups: BTreeMap<String, Vec<&FederationMcpTool>> = BTreeMap::new();
    let mut order = Vec::new();
    for tool in &cat.mcp_tools {
        let sid = federation_tool_service_id(tool);
        if sid.is_empty() {
            continue;
        }
        if !groups.contains_key(&sid) {
            order.push(sid.clone());
        }
        groups.entry(sid).or_default().push(tool);
    }

    let mut legacy_tools = Vec::new();
    for svc_id in order {
        let Some(svc_tools) = groups.remove(&svc_id) else {
            continue;
        };
        let scoped_id = format!("peer:{peer_id}/{svc_id}");
        if legacy_enabled && !explicit_ids.contains(scoped_id.as_str()) {
            legacy_tools.extend(
                svc_tools
                    .into_iter()
                    .map(|t| tool_entry_json(t, peer_id, peer_id, index)),
            );
            continue;
        }
        let virtual_id = format!("{peer_id}/{svc_id}");
        let svc_label = labels.get(&svc_id).map_or(svc_id.as_str(), String::as_str);
        let entry_name = if svc_label.is_empty() {
            display_peer.to_string()
        } else {
            format!("{display_peer} · {svc_label}")
        };
        let tools_json: Vec<Value> = svc_tools
            .into_iter()
            .map(|t| tool_entry_json(t, peer_id, &virtual_id, index))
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
        if *health != PeerHealth::Unreachable && !cat.mcp_tools.is_empty() {
            push_peer_service_entries(
                (&peer.id, &peer.name, pzone, peer.env.as_deref()),
                cat,
                &assignments,
                &mut list,
                &mut index,
            );
        }
    }
    (Value::Array(list), index)
}
