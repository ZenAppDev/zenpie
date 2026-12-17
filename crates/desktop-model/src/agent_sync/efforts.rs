use zenpie_api::ModelPolicyDto;

use super::{AgentModelDetail, AgentSyncPolicy};

pub const DEFAULT_REASONING_EFFORT: &str = "high";

pub fn highest_supported_effort(efforts: &[String]) -> Option<&str> {
    const RANKED: [&str; 6] = ["max", "xhigh", "high", "medium", "low", "minimal"];
    for target in RANKED {
        if let Some(found) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case(target))
        {
            return Some(found.trim());
        }
    }
    efforts.iter().rev().map(|e| e.trim()).find(|e| {
        !e.is_empty()
            && !e.eq_ignore_ascii_case("off")
            && !e.eq_ignore_ascii_case("none")
            && !e.eq_ignore_ascii_case("default")
    })
}

pub fn default_supported_effort(efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    clamp_effort_nearest(DEFAULT_REASONING_EFFORT, efforts)
        .or_else(|| highest_supported_effort(efforts).map(ToString::to_string))
}

fn clamp_effort_nearest(desired: &str, efforts: &[String]) -> Option<String> {
    zenpie_api::clamp_effort(desired, efforts)
}

pub fn reconcile_effort_for_model(current: Option<&str>, efforts: &[String]) -> Option<String> {
    resolve_effective_agent_effort(current, None, efforts)
}

pub fn resolve_effective_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    for candidate in [policy_effort, gateway_effort] {
        if let Some(cur) = candidate
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            && let Some(clamped) = clamp_effort_nearest(cur, efforts)
        {
            return Some(clamped);
        }
    }
    default_supported_effort(efforts)
}

pub fn resolve_sync_reasoning_effort(
    model_details: &[AgentModelDetail],
    policy: &AgentSyncPolicy,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: &str,
) -> Option<String> {
    let active_efforts = model_details
        .first()
        .map(|d| d.reasoning_efforts.as_slice())
        .unwrap_or(&[]);
    let gateway_effort = model_policy.and_then(|p| p.reasoning_effort_for_agent(Some(agent_id)));
    resolve_effective_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        active_efforts,
    )
}
