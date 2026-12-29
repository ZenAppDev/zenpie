use axum::http::HeaderMap;
use deser::{Deserialize, Serialize};
use zenpie_api::{BillingMode, ModelPricing, RouteDecisionTrace, UsagePurpose, federation_headers};
use zenpie_core::config::GatewayConfig;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode};
use zenpie_host::wasm::{HostKeyPools, KeyPoolRegistry};
use zenpie_x::crypto::{Sha256Hasher, hex_lower};
use zenpie_x::json::Value;

use crate::gateway::Shared;
use crate::gateway::admin::parse_provider_descriptors;

const GENERIC_SESSION_HEADERS: &[&str] = &[
    federation_headers::SESSION,
    "session_id",
    "session-id",
    "x-session-id",
];

pub(crate) const MAX_DIGEST_CHARS: usize = 1500;
const FIRST_USER_BASE_BUDGET: usize = 500;
const LAST_USER_BASE_BUDGET: usize = 1000;
const REDACT_LOOKAHEAD_CHARS: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct InboundRoutingFeatures {
    #[deser(default)]
    pub(crate) raw_session_id: String,
    #[deser(default)]
    pub(crate) first_user_hash: String,
    #[deser(default)]
    pub(crate) has_images: bool,
    #[deser(default)]
    pub(crate) is_compact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouteFeatures {
    pub(crate) raw_session_id: String,
    pub(crate) session_key: String,
    pub(crate) first_user_hash: String,
    pub(crate) has_images: bool,
    pub(crate) is_compact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PromptDigest {
    #[deser(skip_serializing_if = Option::is_none)]
    pub(crate) first_user: Option<String>,
    pub(crate) last_user: String,
    pub(crate) input_chars: u32,
    pub(crate) truncated: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum RouterStepReply<C> {
    NeedPromptDigest,
    Resolved {
        candidates: Vec<C>,
        decision: Option<RouteDecisionTrace>,
    },
}

pub(crate) fn parse_router_reply<C: for<'de> deser::Deserialize<'de>>(
    v: Value,
) -> RouterStepReply<C> {
    match v {
        Value::Array(_) => RouterStepReply::Resolved {
            candidates: zenpie_x::json::from_value_direct(v).unwrap_or_default(),
            decision: None,
        },
        Value::Object(mut map) => {
            if map.get("need_prompt_digest").and_then(Value::as_bool) == Some(true) {
                return RouterStepReply::NeedPromptDigest;
            }
            let candidates = map
                .remove("candidates")
                .and_then(|c| zenpie_x::json::from_value_direct(c).ok())
                .unwrap_or_default();
            let decision = map
                .remove("decision")
                .and_then(|d| zenpie_x::json::from_value_direct(d).ok());
            RouterStepReply::Resolved {
                candidates,
                decision,
            }
        }
        _ => RouterStepReply::Resolved {
            candidates: Vec::new(),
            decision: None,
        },
    }
}

pub(crate) fn should_break_affinity(status: Option<u16>, code: Option<ErrorCode>) -> bool {
    if let Some(st) = status {
        return st == 401 || st == 402 || st == 403 || st == 404 || st == 429 || st >= 500;
    }
    !matches!(code, Some(ErrorCode::InvalidInput))
}

pub(crate) fn build_session_key(
    caller_key_id: &str,
    requested_model: &str,
    session_id: &str,
) -> String {
    let mut h = Sha256Hasher::new();
    for part in [caller_key_id, requested_model, session_id] {
        h.update(part.len().to_string().as_bytes());
        h.update(b":");
        h.update(part.as_bytes());
        h.update(b"|");
    }
    let digest = h.finalize();
    format!("sk_{}", hex_lower(&digest[..16]))
}

fn generic_header_session(headers: &HeaderMap) -> Option<String> {
    GENERIC_SESSION_HEADERS.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

pub(crate) fn extract_route_features_meta(
    inbound: Option<&InboundRoutingFeatures>,
    prompt_cache_key: Option<&str>,
    metadata_session_id: Option<&str>,
    headers: &HeaderMap,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    let raw_session_id = inbound
        .map(|inb| inb.raw_session_id.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| prompt_cache_key.map(str::to_string))
        .or_else(|| metadata_session_id.map(str::to_string))
        .or_else(|| generic_header_session(headers))
        .unwrap_or_else(|| "default".to_string());
    let session_key = build_session_key(caller_key_id, requested_model, &raw_session_id);
    RouteFeatures {
        raw_session_id,
        session_key,
        first_user_hash: inbound.map_or_else(String::new, |inb| inb.first_user_hash.clone()),
        has_images: inbound.is_some_and(|inb| inb.has_images),
        is_compact: inbound.is_some_and(|inb| inb.is_compact),
    }
}

pub(crate) fn passthrough_route_features(
    headers: &HeaderMap,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    let raw_session_id = generic_header_session(headers).unwrap_or_else(|| "passthrough".into());
    let session_key = build_session_key(caller_key_id, requested_model, &raw_session_id);
    RouteFeatures {
        raw_session_id,
        session_key,
        first_user_hash: String::new(),
        has_images: false,
        is_compact: false,
    }
}

fn parse_purpose_hint(raw: &str) -> (Option<UsagePurpose>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if let Some((head, tail)) = trimmed.split_once(':') {
        let tag = tail.trim();
        if let Some(p) = UsagePurpose::parse(head) {
            return (Some(p), (!tag.is_empty()).then(|| tag.to_string()));
        }
    }
    if let Some(p) = UsagePurpose::parse(trimmed) {
        return (Some(p), None);
    }
    (None, Some(trimmed.to_string()))
}

fn infer_auxiliary_purpose_parts(max_tok: Option<u64>, snippet: &str) -> Option<UsagePurpose> {
    if snippet.is_empty() {
        return None;
    }
    if snippet.contains("compact") && snippet.contains("conversation")
        || snippet.contains("summarize the conversation")
    {
        return Some(UsagePurpose::Compaction);
    }
    if max_tok.is_some_and(|m| m <= 256) {
        if snippet.contains("generate a title")
            || snippet.contains("session title")
            || snippet.contains("concise title")
            || snippet.contains("conversation title")
        {
            return Some(UsagePurpose::TitleGen);
        }
        if snippet.contains("progress summary")
            || snippet.contains("3-5 words")
            || snippet.contains("brief summary of progress")
        {
            return Some(UsagePurpose::AgentSummary);
        }
        if snippet.contains("auto mode")
            || snippet.contains("safety check")
            || snippet.contains("security check")
            || snippet.contains("approve or deny")
        {
            return Some(UsagePurpose::AutoCheck);
        }
        if snippet.contains("predict the next")
            || snippet.contains("autocomplete")
            || snippet.contains("suggest next input")
        {
            return Some(UsagePurpose::Suggestion);
        }
    }
    None
}

pub(crate) fn classify_inference_purpose_meta(
    purpose_hint: Option<&str>,
    key_purpose: Option<&str>,
    subagent_hint: Option<&str>,
    protocol: &str,
    is_compact: bool,
    max_tok: Option<u64>,
    snippet: &str,
) -> (UsagePurpose, Option<String>) {
    let (hdr_purpose, hdr_tag) = purpose_hint.map(parse_purpose_hint).unwrap_or((None, None));
    let (kp, key_tag) = key_purpose.map(parse_purpose_hint).unwrap_or((None, None));
    let tag = hdr_tag.or(key_tag);
    if let Some(p) = hdr_purpose {
        return (p, tag);
    }
    if let Some(p) = match protocol {
        "embeddings" => Some(UsagePurpose::Embedding),
        "rerank" => Some(UsagePurpose::Rerank),
        "images" | "videos" => Some(UsagePurpose::MediaGen),
        _ => None,
    } {
        return (p, tag);
    }
    if is_compact {
        return (UsagePurpose::Compaction, tag);
    }
    if subagent_hint.is_some_and(|s| !s.trim().is_empty()) {
        return (UsagePurpose::Subagent, tag);
    }
    if let Some(aux) = infer_auxiliary_purpose_parts(max_tok, snippet) {
        return (aux, tag);
    }
    if let Some(p) = kp {
        return (p, tag);
    }
    (UsagePurpose::Chat, tag)
}

fn runtime_provider_base_url(
    cfg: &GatewayConfig,
    plugin_id: &str,
    provider_id: &str,
) -> Option<String> {
    let settings = cfg.settings(plugin_id, "default");
    let pick_url = |obj: &Value| -> Option<String> {
        ["base_url", "endpoint", "api_base", "url"]
            .iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    if let Some(instances) = settings.get("instances").and_then(Value::as_array) {
        for item in instances {
            if item.get("id").and_then(Value::as_str) == Some(provider_id)
                && let Some(u) = pick_url(item)
            {
                return Some(u);
            }
        }
    }
    if let Some(instances) = settings.get("instances").and_then(Value::as_object)
        && let Some(item) = instances.get(provider_id)
        && let Some(u) = pick_url(item)
    {
        return Some(u);
    }
    pick_url(&settings)
}

pub(crate) async fn resolve_provider_billing_mode(
    s: &Shared,
    cfg: &GatewayConfig,
    plugin_id: &str,
    provider_id: &str,
    pool_id: Option<&str>,
    model_id: Option<&str>,
) -> BillingMode {
    if let Some(override_mode) = cfg.pricing_overrides.provider_billing_mode(provider_id) {
        return override_mode;
    }
    if model_id.is_some_and(|m| m.trim().to_ascii_lowercase().ends_with(":free")) {
        return BillingMode::Free;
    }
    let rev = s.revision();
    let effective_pool = pool_id.unwrap_or(provider_id);
    if let Some(cached) =
        s.provider_models
            .cached_billing_mode(rev, plugin_id, provider_id, effective_pool)
    {
        return cached;
    }
    let mode = if plugin_id.is_empty() || !s.loader.has_slot(plugin_id, Slot::Provider) {
        BillingMode::Payg
    } else {
        let ctx = CallContext::host().with_budget(std::time::Duration::from_secs(3));
        let Ok(raw) = s
            .loader
            .call_cached_metadata(plugin_id, &ctx, "provider", "list-providers", b"{}")
            .await
        else {
            return BillingMode::Payg;
        };
        let Some(desc) = parse_provider_descriptors(&raw).into_iter().find(|d| {
            d.id == provider_id
                || d.aliases
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(provider_id))
        }) else {
            return BillingMode::Payg;
        };
        let runtime_url = runtime_provider_base_url(cfg, plugin_id, provider_id);
        let eff_url = runtime_url.as_deref().or(desc.default_base_url.as_deref());
        let resolved = BillingMode::from_provider_descriptor(
            desc.plan.as_deref(),
            desc.kind.as_deref(),
            eff_url,
        );
        if resolved == BillingMode::Payg
            && desc.plan.is_none()
            && s.keypools
                .all_keys_match_prefix(plugin_id, effective_pool, "sk-cp-")
        {
            BillingMode::Subscription
        } else {
            resolved
        }
    };
    s.provider_models
        .store_billing_mode(rev, plugin_id, provider_id, effective_pool, mode);
    mode
}

pub(crate) fn resolve_effective_pricing_json(
    cfg: &GatewayConfig,
    provider_id: Option<&str>,
    model_id: &str,
    base_pricing: Option<ModelPricing>,
) -> Option<Value> {
    let resolved = match (
        cfg.pricing_overrides.model_override(provider_id, model_id),
        base_pricing,
    ) {
        (Some(ov), Some(base)) => {
            let mut merged = ov.sanitized().with_source("override");
            merged.merge_fallback(&base);
            Some(merged)
        }
        (Some(ov), None) => Some(ov.sanitized().with_source("override")),
        (None, Some(base)) => Some(base),
        (None, None) => None,
    };
    resolved
        .filter(|p| !p.is_empty())
        .and_then(|p| zenpie_x::json::to_value_direct(&p).ok())
}

const CATALOG_PRICING_POS_TTL_SECS: u64 = 600;
const CATALOG_PRICING_NEG_TTL_SECS: u64 = 60;

pub(crate) async fn resolve_request_pricing(
    s: &Shared,
    cfg: &GatewayConfig,
    plugin_id: &str,
    provider_id: &str,
    model_ids: &[&str],
    base_pricing: Option<ModelPricing>,
) -> Option<Value> {
    let mut models: Vec<String> = Vec::new();
    for raw in model_ids {
        let m = raw.trim();
        if !m.is_empty() && !models.iter().any(|x| x.eq_ignore_ascii_case(m)) && models.len() < 8 {
            models.push(m.to_string());
        }
    }
    let prov_key = provider_id.trim();
    let prov_opt = if prov_key.is_empty() {
        None
    } else {
        Some(prov_key)
    };
    let ov_model = models
        .iter()
        .find(|id| cfg.pricing_overrides.model_override(prov_opt, id).is_some())
        .cloned()
        .or_else(|| models.first().cloned());

    let mut base = base_pricing.filter(|p| !p.is_empty());
    if base.is_none() {
        for id in &models {
            if let Some((_, item)) = s.provider_models.find_model(plugin_id, provider_id, id)
                && let Some(p) = item.pricing()
            {
                base = Some(p);
                break;
            }
        }
    }
    if base.is_none() && !prov_key.is_empty() && !models.is_empty() && !s.safe_mode {
        let now = zenpie_x::now_unix_secs();
        let mut missing: Vec<String> = Vec::new();
        let mut hits: std::collections::BTreeMap<String, Option<ModelPricing>> =
            std::collections::BTreeMap::new();
        for id in &models {
            if let Some(hit) =
                s.provider_models
                    .cached_catalog_pricing(plugin_id, provider_id, id, now)
            {
                hits.insert(id.clone(), hit);
            } else if !missing.iter().any(|m| m.eq_ignore_ascii_case(id)) {
                missing.push(id.clone());
            }
        }
        if !missing.is_empty() {
            let fetched =
                crate::gateway::provider_models::query_catalog_pricing(s, prov_key, &missing).await;
            for id in &missing {
                let found = fetched
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(id))
                    .map(|(_, v)| v.clone());
                let ttl = if found.is_some() {
                    CATALOG_PRICING_POS_TTL_SECS
                } else {
                    CATALOG_PRICING_NEG_TTL_SECS
                };
                s.provider_models.store_catalog_pricing(
                    plugin_id,
                    prov_key,
                    id,
                    now.saturating_add(ttl),
                    found.clone(),
                );
                hits.insert(id.clone(), found);
            }
        }
        for id in &models {
            if let Some(Some(p)) = hits.get(id) {
                base = Some(p.clone());
                break;
            }
        }
    }
    if base.is_none() {
        for id in &models {
            if let Some(p) = lookup_fallback_model_pricing(s, cfg, id) {
                base = Some(p);
                break;
            }
        }
    }

    let ov_key = ov_model?;
    resolve_effective_pricing_json(cfg, prov_opt, &ov_key, base)
}

pub(crate) fn lookup_fallback_model_pricing(
    s: &Shared,
    cfg: &GatewayConfig,
    model_id: &str,
) -> Option<ModelPricing> {
    let active = crate::gateway::provider_models::active_provider_plugins(s);
    s.provider_models
        .find_fallback_pricing(cfg, &active, model_id)
}

pub(crate) use super::pipeline::redact_static_secrets;

fn take_chars(s: &str, max_chars: usize) -> (&str, bool) {
    if max_chars == 0 {
        return ("", !s.is_empty());
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&s[..byte_idx], true),
        None => (s, false),
    }
}

fn truncate_clean_redacted(s: &str, budget: usize) -> (String, bool) {
    let (prefix, cut) = take_chars(s, budget);
    if !cut {
        return (prefix.to_string(), false);
    }
    let next_is_bullet = s[prefix.len()..].starts_with('•');
    if next_is_bullet {
        let trimmed = prefix.trim_end_matches('•');
        return (trimmed.to_string(), true);
    }
    (prefix.to_string(), true)
}

fn sanitize_and_fit(text: &str, budget: usize, keypools: &HostKeyPools) -> (String, bool) {
    let (rough, rough_cut) = take_chars(text, budget.saturating_add(REDACT_LOOKAHEAD_CHARS));
    let dynamic_redacted = keypools.redact(rough);
    let fully_redacted = redact_static_secrets(&dynamic_redacted);
    let (fitted, final_cut) = truncate_clean_redacted(&fully_redacted, budget);
    (fitted, rough_cut || final_cut)
}

fn extract_generic_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for block in blocks {
                if let Some(t) = block
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(t);
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

pub(crate) fn finalize_prompt_digest(
    first_raw: Option<&str>,
    last_raw: &str,
    input_chars: usize,
    truncated_or_stripped: bool,
    keypools: &HostKeyPools,
) -> PromptDigest {
    let first_clean = first_raw.filter(|s| !s.is_empty());
    let f_len = first_clean.map_or(0, |s| s.chars().count());
    let l_len = last_raw.chars().count();
    let (first_budget, last_budget) = if f_len == 0 {
        (0, MAX_DIGEST_CHARS)
    } else if f_len + l_len <= MAX_DIGEST_CHARS {
        (f_len, l_len)
    } else if l_len <= LAST_USER_BASE_BUDGET {
        (MAX_DIGEST_CHARS - l_len, l_len)
    } else if f_len <= FIRST_USER_BASE_BUDGET {
        (f_len, MAX_DIGEST_CHARS - f_len)
    } else {
        (FIRST_USER_BASE_BUDGET, LAST_USER_BASE_BUDGET)
    };

    let mut was_truncated = false;
    let first_user = first_clean.map(|f| {
        let (clean, cut) = sanitize_and_fit(f, first_budget, keypools);
        was_truncated |= cut;
        clean
    });
    let (last_user, last_cut) = sanitize_and_fit(last_raw, last_budget, keypools);
    was_truncated |= last_cut;

    PromptDigest {
        first_user,
        last_user,
        input_chars: input_chars.min(u32::MAX as usize) as u32,
        truncated: was_truncated || truncated_or_stripped,
    }
}

pub(crate) fn build_prompt_digest(request: &Value, keypools: &HostKeyPools) -> PromptDigest {
    let mut input_chars = 0usize;
    let mut user_texts: Vec<String> = Vec::new();
    if let Some(messages) = request.get("messages").and_then(Value::as_array) {
        for msg in messages {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or_default();
            if let Some(text) = extract_generic_text(msg.get("content")) {
                input_chars = input_chars.saturating_add(text.chars().count());
                if role == "user" {
                    user_texts.push(text);
                }
            }
        }
    }
    let (first_raw, last_raw) = match user_texts.len() {
        0 => (None, String::new()),
        1 => (None, user_texts[0].clone()),
        n => (Some(user_texts[0].clone()), user_texts[n - 1].clone()),
    };
    finalize_prompt_digest(
        first_raw.as_deref(),
        &last_raw,
        input_chars,
        user_texts.len() > 2,
        keypools,
    )
}
