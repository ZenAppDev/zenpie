//! `DesktopModel` / `DesktopStore` 共用纯辅助函数。

use std::time::{SystemTime, UNIX_EPOCH};

use zenpie_api::{McpConfigDto, RequestTrace, Targets, TraceHop};

use crate::demo::normalize_agent_id;
use crate::federation::TraceRow;
use crate::orrery::math::NodeStatus;

pub(super) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(super) fn push_unique(list: &mut Vec<String>, item: &str) {
    if !item.is_empty() && !list.iter().any(|x| x == item) {
        list.push(item.to_string());
    }
}

pub(super) fn key_health_status(key: &zenpie_api::PoolKeyStatus) -> NodeStatus {
    let health = key.health.trim().to_ascii_lowercase();
    if matches!(
        health.as_str(),
        "error" | "invalid" | "auth_error" | "unauthorized" | "revoked"
    ) {
        return NodeStatus::Err;
    }
    if matches!(health.as_str(), "rate_limited" | "cooldown" | "degraded")
        || key.cooldown_secs.is_some_and(|s| s > 0)
    {
        return NodeStatus::Warn;
    }
    NodeStatus::Neutral
}

/// 生成 1–2 字符 Agent 缩写（与 `AgentStrip` 对齐）。
pub fn agent_short_label(agent_id: &str, name: &str) -> String {
    match normalize_agent_id(agent_id).as_str() {
        "opencode" => "OC".to_string(),
        "claude" => "CC".to_string(),
        "codex" => "CX".to_string(),
        "pi" => "PI".to_string(),
        "zed" => "ZD".to_string(),
        "dsh" => "DS".to_string(),
        _ => {
            let chars: Vec<char> = name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .take(2)
                .collect();
            if chars.is_empty() {
                "AG".to_string()
            } else {
                chars.into_iter().collect::<String>().to_uppercase()
            }
        }
    }
}

pub(crate) fn apply_agent_visibility(
    assignment: &mut zenpie_decl::Assignment,
    norm_agent: &str,
    assign: bool,
    eligible_managed: &[String],
) {
    if assign {
        if !assignment.enabled {
            assignment.enabled = true;
            assignment.targets = Targets::Specific {
                agents: vec![norm_agent.to_string()],
            };
            return;
        }
        match &mut assignment.targets {
            Targets::Global => {}
            Targets::Specific { agents } => {
                if !agents.iter().any(|a| normalize_agent_id(a) == norm_agent) {
                    agents.push(norm_agent.to_string());
                }
            }
            _ => {
                assignment.targets = Targets::Specific {
                    agents: vec![norm_agent.to_string()],
                };
            }
        }
    } else {
        if !assignment.enabled {
            return;
        }
        match &mut assignment.targets {
            Targets::Global => {
                let remaining: Vec<String> = eligible_managed
                    .iter()
                    .filter(|a| a.as_str() != norm_agent)
                    .cloned()
                    .collect();
                assignment.enabled = !remaining.is_empty();
                assignment.targets = Targets::Specific { agents: remaining };
            }
            Targets::Specific { agents } => {
                agents.retain(|a| normalize_agent_id(a) != norm_agent);
                if agents.is_empty() {
                    assignment.enabled = false;
                }
            }
            _ => {
                let remaining: Vec<String> = eligible_managed
                    .iter()
                    .filter(|a| a.as_str() != norm_agent)
                    .cloned()
                    .collect();
                assignment.enabled = !remaining.is_empty();
                assignment.targets = Targets::Specific { agents: remaining };
            }
        }
    }
}

pub(crate) fn sync_mcp_config_assignment(
    mcp_config: &mut McpConfigDto,
    assignment: &zenpie_decl::Assignment,
) {
    if let Some(existing) = mcp_config
        .assignments
        .iter_mut()
        .find(|a| a.id == assignment.id)
    {
        *existing = assignment.clone();
    } else {
        mcp_config.assignments.push(assignment.clone());
    }
}

pub(super) fn trace_row_to_request_trace(row: &TraceRow) -> RequestTrace {
    let hops = if row.hops.is_empty() && !row.provider.is_empty() {
        vec![TraceHop {
            target: if row.kind == "mcp" {
                "mcp".into()
            } else {
                "provider".into()
            },
            provider: Some(row.provider.clone()),
            model: Some(row.target.clone()),
            status: Some(row.status),
            latency_ms: row.total_ms,
            outcome: if row.status < 400 {
                "ok".into()
            } else {
                "failed".into()
            },
            ..TraceHop::default()
        }]
    } else {
        row.hops.clone()
    };

    RequestTrace {
        request_id: row.request_id.clone(),
        started_at_ms: row.started_at_ms,
        kind: row.kind.clone(),
        agent: if row.agent.is_empty() || row.agent.starts_with('（') {
            None
        } else {
            Some(row.agent.clone())
        },
        key_id: row.key_id.clone(),
        model: Some(row.target.clone()),
        protocol: row.protocol.clone(),
        status: row.status,
        total_ms: row.total_ms,
        ttft_ms: row.ttft_ms,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        actual_model: row.actual_model.clone(),
        served_model: row.served_model.clone(),
        reasoning_effort: row.reasoning_effort.clone(),
        reasoning_tokens: row.reasoning_tokens,
        reasoning_observed: row.reasoning_observed,
        cache_read_tokens: row.cache_read_tokens,
        cache_write_tokens: row.cache_write_tokens,
        stop_reason: row.stop_reason.clone(),
        error_summary: row.error_summary.clone(),
        hops,
        cross_zone_fallback: row.cross_zone_fallback,
        ..RequestTrace::default()
    }
}
