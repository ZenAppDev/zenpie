use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_api::RouteDecisionTrace;
use zenpie_host::bus::ErrorCode;
use zenpie_host::wasm::{HostKeyPools, KeyPoolRegistry};
use zenpie_x::crypto::{Sha256Hasher, hex_lower};

const GENERIC_SESSION_HEADERS: &[&str] = &["session_id", "session-id", "x-session-id"];

pub(crate) const MAX_DIGEST_CHARS: usize = 1500;
const FIRST_USER_BASE_BUDGET: usize = 500;
const LAST_USER_BASE_BUDGET: usize = 1000;
const REDACT_LOOKAHEAD_CHARS: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct InboundRoutingFeatures {
    #[serde(default)]
    pub(crate) raw_session_id: String,
    #[serde(default)]
    pub(crate) first_user_hash: String,
    #[serde(default)]
    pub(crate) has_images: bool,
    #[serde(default)]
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
    #[serde(skip_serializing_if = "Option::is_none")]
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

pub(crate) fn parse_router_reply<C: serde::de::DeserializeOwned>(v: Value) -> RouterStepReply<C> {
    match v {
        Value::Array(_) => RouterStepReply::Resolved {
            candidates: zenpie_x::json::from_value(v).unwrap_or_default(),
            decision: None,
        },
        Value::Object(mut map) => {
            if map.get("need_prompt_digest").and_then(Value::as_bool) == Some(true) {
                return RouterStepReply::NeedPromptDigest;
            }
            let candidates = map
                .remove("candidates")
                .and_then(|c| zenpie_x::json::from_value(c).ok())
                .unwrap_or_default();
            let decision = map
                .remove("decision")
                .and_then(|d| zenpie_x::json::from_value(d).ok());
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
        return st == 401 || st == 403 || st == 404 || st == 429 || st >= 500;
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

pub(crate) fn extract_route_features(
    inbound: Option<&InboundRoutingFeatures>,
    request: &Value,
    headers: &HeaderMap,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    let raw_session_id = inbound
        .map(|inb| inb.raw_session_id.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            request
                .get("prompt_cache_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            request
                .pointer("/metadata/session_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::HeaderValue;
    use serde_json::json;
    use zenpie_core::{KeyId, KeySlot, PoolConfig, SystemClock};

    use super::*;

    #[test]
    fn route_features_consumes_inspect_inbound_and_falls_back_cleanly_without_plugin() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("hdr-sess-1"));
        let req = json!({
            "prompt_cache_key": "cache-key-1",
            "messages": [{"role": "user", "content": "hi"}]
        });

        let from_plugin = InboundRoutingFeatures {
            raw_session_id: "pfx_0123456789abcdef".into(),
            first_user_hash: "fedcba9876543210".into(),
            has_images: true,
            is_compact: true,
        };
        let f_inb = extract_route_features(Some(&from_plugin), &req, &headers, "k1", "m1");
        assert_eq!(f_inb.raw_session_id, "pfx_0123456789abcdef");
        assert_eq!(f_inb.first_user_hash, "fedcba9876543210");
        assert!(f_inb.has_images);
        assert!(f_inb.is_compact);
        assert_eq!(
            f_inb.session_key,
            build_session_key("k1", "m1", "pfx_0123456789abcdef")
        );

        let f_fallback = extract_route_features(None, &req, &headers, "k1", "m1");
        assert_eq!(f_fallback.raw_session_id, "cache-key-1");
        assert!(!f_fallback.has_images);
        assert!(!f_fallback.is_compact);

        let f_hdr = extract_route_features(None, &json!({}), &headers, "k1", "m1");
        assert_eq!(f_hdr.raw_session_id, "hdr-sess-1");

        let f_def = extract_route_features(None, &json!({}), &HeaderMap::new(), "k1", "m1");
        assert_eq!(f_def.raw_session_id, "default");
    }

    #[test]
    fn session_key_length_prefix_has_zero_delimiter_collision() {
        let a = build_session_key("k:a", "b", "s");
        let b = build_session_key("k", "a:b", "s");
        assert_ne!(a, b);
        assert!(a.starts_with("sk_"));
        assert_eq!(a.len(), 35);
        assert_eq!(b.len(), 35);
    }

    #[test]
    fn prompt_digest_budget_allocation_and_boundary_secret_redaction() {
        let pools = HostKeyPools::default();
        pools.insert(
            "test-router",
            "jev-main",
            PoolConfig::default(),
            vec![(KeySlot::new(KeyId(1)), "custom-pool-secret-xyz".into())],
            Arc::new(SystemClock),
        );

        let prefix = "中".repeat(1497);
        let single_turn = json!({
            "messages": [{
                "role": "user",
                "content": format!("{prefix}sk-live-secret1234567890 tail")
            }]
        });
        let d = build_prompt_digest(&single_turn, &pools);
        assert!(d.first_user.is_none());
        assert!(d.truncated);
        assert!(d.last_user.chars().count() <= MAX_DIGEST_CHARS);
        assert!(
            !d.last_user.contains("sk-"),
            "跨 1500 边界凭据不得残留前缀：{}",
            &d.last_user[d.last_user.len().saturating_sub(24)..]
        );
        assert!(!d.last_user.contains("secret1234567890"));

        let secrets_req = json!({
            "messages": [{
                "role": "user",
                "content": "pool=custom-pool-secret-xyz key=sk-live-secret1234567890 auth=Bearer eyJhbGciOiJIUzI1NiJ9.secret zpk=zpk_test_secret_999 enc=enc:v1:ciphertext1234 safe=disk-space"
            }]
        });
        let d2 = build_prompt_digest(&secrets_req, &pools);
        for leaked in [
            "custom-pool-secret-xyz",
            "sk-live-secret1234567890",
            "eyJhbGciOiJIUzI1NiJ9",
            "zpk_test_secret_999",
            "enc:v1:ciphertext1234",
        ] {
            assert!(
                !d2.last_user.contains(leaked),
                "凭据未打码: {leaked} in {}",
                d2.last_user
            );
        }
        assert!(d2.last_user.contains("••••"));
        assert!(d2.last_user.contains("safe=disk-space"));

        let multi_borrow_last = json!({
            "messages": [
                {"role": "user", "content": "a".repeat(300)},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "b".repeat(1400)}
            ]
        });
        let dm = build_prompt_digest(&multi_borrow_last, &pools);
        assert_eq!(
            dm.first_user.as_deref().map(|s| s.chars().count()),
            Some(300)
        );
        assert_eq!(dm.last_user.chars().count(), 1200);
        assert!(dm.truncated);

        let multi_both = json!({
            "messages": [
                {"role": "user", "content": "a".repeat(800)},
                {"role": "user", "content": "b".repeat(1200)}
            ]
        });
        let db = build_prompt_digest(&multi_both, &pools);
        assert_eq!(
            db.first_user.as_deref().map(|s| s.chars().count()),
            Some(500)
        );
        assert_eq!(db.last_user.chars().count(), 1000);
        assert!(db.truncated);
    }

    #[test]
    fn on_outcome_error_classification_matches_spec() {
        for st in [401, 403, 404, 429, 500, 502, 503, 504] {
            assert!(
                should_break_affinity(Some(st), None),
                "HTTP {st} 应打破亲和"
            );
        }
        for st in [400, 413, 422] {
            assert!(
                !should_break_affinity(Some(st), None),
                "HTTP {st} 不应打破亲和"
            );
        }
        assert!(should_break_affinity(None, Some(ErrorCode::Timeout)));
        assert!(should_break_affinity(
            None,
            Some(ErrorCode::DeviceUnavailable)
        ));
        assert!(!should_break_affinity(None, Some(ErrorCode::InvalidInput)));
    }

    #[test]
    fn passthrough_route_features_skips_chat_message_scanning() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("rag-sess-42"));
        let f = passthrough_route_features(&headers, "k1", "text-embedding-3-large");
        assert_eq!(f.raw_session_id, "rag-sess-42");
        assert!(f.session_key.starts_with("sk_"));
        assert!(f.first_user_hash.is_empty());
        assert!(!f.has_images);
        assert!(!f.is_compact);

        let f_default =
            passthrough_route_features(&HeaderMap::new(), "k1", "text-embedding-3-large");
        assert_eq!(f_default.raw_session_id, "passthrough");
        assert!(f_default.first_user_hash.is_empty());
        assert!(!f_default.has_images);
        assert!(!f_default.is_compact);
    }
}
