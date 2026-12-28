use zenpie_api::ModelPolicyDto;

use super::{AgentModelDetail, AgentSyncPolicy};

pub const REASONING_EFFORT_FIELD: &str = "reasoning_effort";

fn clean_effort(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .map(str::to_string)
}

fn clamp_effort_nearest(desired: &str, efforts: &[String]) -> Option<String> {
    zenpie_api::clamp_effort(desired, efforts)
}

pub fn explicit_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    [policy_effort, gateway_effort]
        .into_iter()
        .find_map(|candidate| {
            clean_effort(candidate).and_then(|cur| clamp_effort_nearest(&cur, efforts))
        })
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
    explicit_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        active_efforts,
    )
}

pub fn sync_effort_update(desired: Option<&str>, applied: Option<&str>) -> Option<Option<String>> {
    let normalize = |raw: Option<&str>| clean_effort(raw).map(|s| s.to_ascii_lowercase());
    let desired = normalize(desired);
    if desired == normalize(applied) {
        return None;
    }
    Some(desired)
}
