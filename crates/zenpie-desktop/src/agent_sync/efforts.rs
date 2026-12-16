//! Reasoning effort reconciliation helpers for AI tool synchronization (`agent_sync`).

use zenpie_api::ModelPolicyDto;

use super::{AgentModelDetail, AgentSyncPolicy};

/// Return the highest active thinking effort level supported by a model.
///
/// Ranking: `max` > `xhigh` > `high` > `medium` > `low` > `minimal`, ignoring `off` / `none`.
/// Falls back to the last non-off custom token when no standard tier is present.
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

/// Clamp `desired` effort onto the nearest supported level in `efforts`.
fn clamp_effort_nearest(desired: &str, efforts: &[String]) -> Option<String> {
    zenpie_api::clamp_effort(desired, efforts)
}

/// Reconcile a saved thinking effort against a target model's supported `efforts`.
///
/// - Non-reasoning model (`efforts.is_empty()`): returns `None`.
/// - Explicit choice: exact match -> `"off"`/`"none"` equivalence -> nearest supported effort
///   (tie-breaks to the higher level) instead of silently jumping to the highest tier.
/// - Missing (`None`, blank, or `"default"`) or unrecognized custom token: defaults to
///   [`highest_supported_effort`].
pub fn reconcile_effort_for_model(current: Option<&str>, efforts: &[String]) -> Option<String> {
    resolve_effective_agent_effort(current, None, efforts)
}

/// Resolve the effective thinking effort for an agent against a model's real supported `efforts`.
///
/// Precedence:
/// 1. Explicit per-agent `policy_effort` (clamped to the nearest level in `efforts`)
/// 2. Gateway `gateway_effort` (`model_policy.reasoning_effort_for_agent`, clamped to nearest)
/// 3. Highest supported effort for the model ([`highest_supported_effort`])
///
/// Always returns `None` when `efforts` is empty (non-reasoning model).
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
    highest_supported_effort(efforts).map(ToString::to_string)
}

/// Resolve the active model's effective thinking effort to emit in `plan-sync`.
///
/// Inspects the active (index 0) model's real `reasoning_efforts` from `model_details`:
/// - Non-reasoning or unknown active model (`reasoning_efforts.is_empty()`): returns `None`.
/// - Reasoning active model: follows explicit `policy.reasoning_effort` -> gateway `model_policy`
///   -> [`highest_supported_effort`] by default.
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
