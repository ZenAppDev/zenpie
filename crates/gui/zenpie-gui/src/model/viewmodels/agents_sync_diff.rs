use std::hash::{Hash, Hasher};

use crate::model::agent_sync::AgentOwnershipMode;
use crate::model::matrix::canonical_agent_id;
use crate::model::session::LiveAgentRow;
use crate::model::state::{LiveMatrix, row_key};

fn hash_json_value(v: &zenpie_x::json::Value, h: &mut impl Hasher) {
    match v {
        zenpie_x::json::Value::Null => 0u8.hash(h),
        zenpie_x::json::Value::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        zenpie_x::json::Value::Number(n) => {
            2u8.hash(h);
            if let Some(i) = n.as_i64() {
                0u8.hash(h);
                i.hash(h);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(h);
                u.hash(h);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(h);
                f.to_bits().hash(h);
            }
        }
        zenpie_x::json::Value::String(s) => {
            3u8.hash(h);
            s.hash(h);
        }
        zenpie_x::json::Value::Array(arr) => {
            4u8.hash(h);
            arr.len().hash(h);
            for item in arr {
                hash_json_value(item, h);
            }
        }
        zenpie_x::json::Value::Object(map) => {
            5u8.hash(h);
            map.len().hash(h);
            for (k, val) in map {
                k.hash(h);
                hash_json_value(val, h);
            }
        }
    }
}

pub fn agent_sync_fingerprint(live: &LiveMatrix, row: &LiveAgentRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let aid = canonical_agent_id(&row.plugin_id);

    row.plugin_id.hash(&mut h);
    row.active.hash(&mut h);
    row.detected.hash(&mut h);
    row.last_snapshot.hash(&mut h);
    row.capabilities.model_support.as_str().hash(&mut h);
    row.capabilities.supports_mcp.hash(&mut h);
    row.capabilities.supports_reasoning_effort.hash(&mut h);
    row.capabilities.rules_paths.hash(&mut h);

    match row.policy.mode {
        AgentOwnershipMode::Private => 0u8,
        AgentOwnershipMode::Merge => 1u8,
        AgentOwnershipMode::FullTakeover => 2u8,
    }
    .hash(&mut h);
    row.policy.default_model.hash(&mut h);
    row.policy.reasoning_effort.hash(&mut h);
    row.policy.hidden_models.hash(&mut h);
    row.policy.picked_models.hash(&mut h);
    row.policy.tier_rows_hidden.hash(&mut h);
    row.policy.yolo_mode.hash(&mut h);
    row.policy.commit_attribution.hash(&mut h);
    row.policy.tier_models.hash(&mut h);
    row.policy.sync_models.hash(&mut h);
    row.policy.sync_mcp.hash(&mut h);
    row.policy.sync_skills.hash(&mut h);
    row.policy.sync_rules.hash(&mut h);

    row.private_state.has_private_rules.hash(&mut h);
    row.private_state.has_managed_rules.hash(&mut h);
    row.private_state.private_mcp_names.hash(&mut h);
    row.private_state.private_skill_names.hash(&mut h);
    row.private_state.managed_skill_names.hash(&mut h);
    if let Some(launch) = &row.launch_status {
        launch.launcher_active.hash(&mut h);
        launch.capability_granted.hash(&mut h);
        launch.has_api_key.hash(&mut h);
        launch.installed_profiles.hash(&mut h);
        launch.drifted_profiles.hash(&mut h);
    }

    live.model_policy.global_max_context_tokens.hash(&mut h);
    live.model_policy
        .per_agent_max_context_tokens
        .get(&aid)
        .hash(&mut h);
    live.model_policy
        .per_agent_reasoning_effort
        .get(&aid)
        .hash(&mut h);

    live.global_rules.exists.hash(&mut h);
    live.global_rules.bytes.hash(&mut h);
    live.global_rules.content.hash(&mut h);

    for base in &live.rows {
        let eff = live.drafts.get(&row_key(base)).unwrap_or(base);
        eff.plugin_id.hash(&mut h);
        eff.assignment.id.hash(&mut h);
        eff.assignment.enabled.hash(&mut h);
        match &eff.assignment.targets {
            zenpie_decl::Targets::Global => 0u8.hash(&mut h),
            zenpie_decl::Targets::Specific { agents } => {
                1u8.hash(&mut h);
                agents.hash(&mut h);
            }
            _ => 2u8.hash(&mut h),
        }
    }
    for srv in &live.mcp_servers {
        srv.id.hash(&mut h);
        srv.url.hash(&mut h);
        srv.command.hash(&mut h);
        srv.args.hash(&mut h);
        srv.label.hash(&mut h);
        srv.auth_pool.hash(&mut h);
    }
    live.detailed_models.len().hash(&mut h);
    for m in &live.detailed_models {
        m.id.hash(&mut h);
        m.owned_by.hash(&mut h);
        m.reasoning_efforts.hash(&mut h);
    }
    live.provider_models.updated_at.hash(&mut h);
    hash_json_value(&live.router_settings, &mut h);

    h.finish()
}

pub fn resolve_agent_has_pending_changes(live: &LiveMatrix, row: &LiveAgentRow) -> bool {
    if row.policy.mode == AgentOwnershipMode::Private {
        return false;
    }
    if let Some(&(_, has_changes)) = live.agent_pending_changes.get(&row.plugin_id) {
        return has_changes;
    }

    let sel_synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();
    !sel_synced
}
