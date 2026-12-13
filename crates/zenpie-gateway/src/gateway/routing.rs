//! 推理路由核心原语：会话键哈希、按需脱敏摘要（`PromptDigest`）、两步回复解析与最小回退特征。
//!
//! 协议专属的消息解析、多模态图片识别、压缩短语检测与 Agent 会话头提取已全部下沉至
//! `Slot::Protocol::translate-request(op="inspect-inbound")`；本模块绝不硬编码协议或 Agent 细节，
//! 也不将任何提问原文写入日志或磁盘。

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_api::RouteDecisionTrace;
use zenpie_host::bus::ErrorCode;
use zenpie_host::wasm::{HostKeyPools, KeyPoolRegistry};
use zenpie_x::crypto::{Sha256Hasher, hex_lower};

/// 通用 HTTP 会话头最小兜底（仅当未启用 `Slot::Protocol` 或未调用 `inspect-inbound` 时使用）。
const GENERIC_SESSION_HEADERS: &[&str] = &["session_id", "session-id", "x-session-id"];

/// `prompt_digest` 首末两条用户消息合并后的 UTF-8 字符总上限。
pub(crate) const MAX_DIGEST_CHARS: usize = 1500;
/// 多轮对话时 `first_user` 的保底字符上限。
const FIRST_USER_BASE_BUDGET: usize = 500;
/// 多轮对话时 `last_user` 的保底字符上限。
const LAST_USER_BASE_BUDGET: usize = 1000;
/// 防跨截断边界凭据泄露的前瞻窗口（UTF-8 字符数）。
const REDACT_LOOKAHEAD_CHARS: usize = 256;

/// `Slot::Protocol` `inspect-inbound` 返回的结构化路由特征载荷。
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

/// Step 1 路由特征（包含宿主侧加盐哈希生成的定长 `session_key`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouteFeatures {
    /// 原始或回退会话标识（仅进程内组合 `session_key` 用，不入日志）。
    pub(crate) raw_session_id: String,
    /// 传给路由插件的确定性定长会话键：`sk_<32-hex>`。
    pub(crate) session_key: String,
    /// 第一条纯用户文本消息的 SHA-256 前 16 位小写十六进制；无用户文本时为空串。
    pub(crate) first_user_hash: String,
    /// 消息中是否包含图片块。
    pub(crate) has_images: bool,
    /// 是否命中会话摘要压缩请求特征。
    pub(crate) is_compact: bool,
}

/// Step 2 按需构造并已脱敏截断的提问摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PromptDigest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) first_user: Option<String>,
    pub(crate) last_user: String,
    pub(crate) input_chars: u32,
    pub(crate) truncated: bool,
}

/// `select-candidates` 返回值的三态解析结果。
#[derive(Debug, Clone)]
pub(crate) enum RouterStepReply<C> {
    /// 插件请求宿主构造脱敏摘要后重入（仅第一步允许接受）。
    NeedPromptDigest,
    /// 最终选路结果（兼容旧版 JSON 数组与新版带 `decision` 对象）。
    Resolved {
        candidates: Vec<C>,
        decision: Option<RouteDecisionTrace>,
    },
}

/// 解析 `select-candidates` 返回值：兼容旧版数组、两步重入指令与新版 `{candidates, decision}` 对象。
pub(crate) fn parse_router_reply<C: serde::de::DeserializeOwned>(v: Value) -> RouterStepReply<C> {
    match v {
        Value::Array(_) => RouterStepReply::Resolved {
            candidates: serde_json::from_value(v).unwrap_or_default(),
            decision: None,
        },
        Value::Object(mut map) => {
            if map.get("need_prompt_digest").and_then(Value::as_bool) == Some(true) {
                return RouterStepReply::NeedPromptDigest;
            }
            let candidates = map
                .remove("candidates")
                .and_then(|c| serde_json::from_value(c).ok())
                .unwrap_or_default();
            let decision = map
                .remove("decision")
                .and_then(|d| serde_json::from_value(d).ok());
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

/// 判断一次上游失败是否应当打破会话亲和（401/403/429/5xx 或非参数类传输/超时错误打破；常规 4xx 保持）。
pub(crate) fn should_break_affinity(status: Option<u16>, code: Option<ErrorCode>) -> bool {
    if let Some(st) = status {
        return st == 401 || st == 403 || st == 429 || st >= 500;
    }
    !matches!(code, Some(ErrorCode::InvalidInput))
}

/// 无碰撞确定性会话键：长度前缀规范编码 `(caller_key_id, requested_model, session_id)` → `sk_<32-hex>`。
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

/// 组装路由特征：优先消费 `Slot::Protocol::inspect-inbound` 提取的协议特征，
/// 未安装协议插件或无需深度探测时安全退回通用轻量字段与头兜底。
pub(crate) fn extract_route_features(
    inbound: Option<&InboundRoutingFeatures>,
    request: &Value,
    headers: &HeaderMap,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    if let Some(inb) = inbound
        && !inb.raw_session_id.trim().is_empty()
    {
        let raw_session_id = inb.raw_session_id.trim().to_string();
        let session_key = build_session_key(caller_key_id, requested_model, &raw_session_id);
        return RouteFeatures {
            raw_session_id,
            session_key,
            first_user_hash: inb.first_user_hash.clone(),
            has_images: inb.has_images,
            is_compact: inb.is_compact,
        };
    }

    let raw_session_id = request
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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
        first_user_hash: String::new(),
        has_images: false,
        is_compact: false,
    }
}

/// 透传协议（`embeddings` / `rerank` / `systemone` / `images` / `videos`）的常数开销路由特征：
/// 跳过一切聊天消息扫描与插件调用，`first_user_hash` 置空，`has_images` 与 `is_compact` 固定为 `false`。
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

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b':' | b'-')
}

fn is_key_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

fn is_enc_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'.' | b'_' | b':' | b'-')
}

/// 纯 Rust 零正则静态凭据打码器：将 `Bearer <tok>`、`sk-*`、`zpk_*`、`zpa_*`、`enc:v1:*`、`enc:sync:v1:*` 替换为 `••••`。
pub(crate) fn redact_static_secrets(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if boundary {
            let rest = &input[i..];
            // 1. Bearer <token>（大小写不敏感）
            if rest.len() > 6 && rest.as_bytes()[..6].eq_ignore_ascii_case(b"bearer") {
                let mut j = i + 6;
                let ws_start = j;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                    j += 1;
                }
                if j > ws_start {
                    let tok_start = j;
                    while j < bytes.len() && is_bearer_token_byte(bytes[j]) {
                        j += 1;
                    }
                    if j - tok_start >= 4 {
                        out.push_str("••••");
                        i = j;
                        continue;
                    }
                }
            }
            // 2. enc:sync:v1:<cipher> / enc:v1:<cipher>
            let enc_prefix_len = if rest.starts_with("enc:sync:v1:") {
                Some("enc:sync:v1:".len())
            } else if rest.starts_with("enc:v1:") {
                Some("enc:v1:".len())
            } else {
                None
            };
            if let Some(plen) = enc_prefix_len {
                let tok_start = i + plen;
                let mut j = tok_start;
                while j < bytes.len() && is_enc_token_byte(bytes[j]) {
                    j += 1;
                }
                if j - tok_start >= 4 {
                    out.push_str("••••");
                    i = j;
                    continue;
                }
            }
            // 3. sk- / zpk_ / zpa_
            let key_prefix_len = if rest.starts_with("sk-") {
                Some(3)
            } else if rest.starts_with("zpk_") || rest.starts_with("zpa_") {
                Some(4)
            } else {
                None
            };
            if let Some(plen) = key_prefix_len {
                let tok_start = i + plen;
                let mut j = tok_start;
                while j < bytes.len() && is_key_token_byte(bytes[j]) {
                    j += 1;
                }
                if j - tok_start >= 4 {
                    out.push_str("••••");
                    i = j;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().expect("valid utf8");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn take_chars(s: &str, max_chars: usize) -> (&str, bool) {
    if max_chars == 0 {
        return ("", !s.is_empty());
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&s[..byte_idx], true),
        None => (s, false),
    }
}

/// 最终精截断：按 UTF-8 字符上限截断，若截断点落在 `"••••"` 内部则回退到该打码串起点。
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

fn extract_pure_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for block in blocks {
                let ty = block.get("type").and_then(Value::as_str);
                if matches!(ty, Some("text" | "input_text"))
                    && let Some(t) = block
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

fn collect_top_system_chars(request: &Value) -> usize {
    let mut total = 0usize;
    if let Some(sys) = request.get("system") {
        match sys {
            Value::String(s) if !s.is_empty() => total += s.chars().count(),
            Value::Array(blocks) => {
                for b in blocks {
                    match b {
                        Value::String(s) if !s.is_empty() => total += s.chars().count(),
                        Value::Object(_)
                            if b.get("type").and_then(Value::as_str) == Some("text") =>
                        {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                total += t.chars().count();
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(instr) = request.get("instructions").and_then(Value::as_str) {
        total += instr.chars().count();
    }
    if let Some(parts) = request
        .pointer("/systemInstruction/parts")
        .or_else(|| request.pointer("/system_instruction/parts"))
        .and_then(Value::as_array)
    {
        for p in parts {
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                total += t.chars().count();
            }
        }
    }
    total
}

/// Step 2 按需构造 `PromptDigest`：协议无关文本扫描、剥离非文本块、1500 字符弹性分配、前瞻防边界泄密双层打码。
pub(crate) fn build_prompt_digest(
    request: &Value,
    _protocol: &str,
    keypools: &HostKeyPools,
) -> PromptDigest {
    let mut input_chars = collect_top_system_chars(request);
    let mut stripped_non_text = false;
    let mut user_texts: Vec<String> = Vec::new();

    let items = request
        .get("messages")
        .or_else(|| request.get("input"))
        .and_then(Value::as_array);
    if let Some(messages) = items {
        for msg in messages {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or_default();
            if role == "tool" || role == "function" {
                stripped_non_text = true;
                continue;
            }
            if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                for block in blocks {
                    let ty = block.get("type").and_then(Value::as_str);
                    if matches!(
                        ty,
                        Some(
                            "tool_use"
                                | "tool_result"
                                | "image"
                                | "image_url"
                                | "input_image"
                                | "document"
                                | "thinking"
                                | "redacted_thinking"
                        )
                    ) {
                        stripped_non_text = true;
                    }
                }
            }
            if matches!(role, "user" | "assistant" | "system" | "developer")
                && let Some(text) = extract_pure_text(msg.get("content"))
            {
                input_chars = input_chars.saturating_add(text.chars().count());
                if role == "user" {
                    user_texts.push(text);
                }
            }
        }
    } else if let Some(Value::String(s)) = request.get("input")
        && !s.is_empty()
    {
        input_chars = input_chars.saturating_add(s.chars().count());
        user_texts.push(s.clone());
    } else if let Some(contents) = request.get("contents").and_then(Value::as_array) {
        for item in contents {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            if let Some(parts) = item.get("parts").and_then(Value::as_array) {
                let mut joined = Vec::new();
                for p in parts {
                    if let Some(t) = p
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        joined.push(t);
                    } else if p.is_object() {
                        stripped_non_text = true;
                    }
                }
                if !joined.is_empty() {
                    let text = joined.join("\n");
                    input_chars = input_chars.saturating_add(text.chars().count());
                    if role == "user" {
                        user_texts.push(text);
                    }
                }
            }
        }
    }

    let (first_raw, last_raw) = match user_texts.len() {
        0 => (None, String::new()),
        1 => (None, user_texts[0].clone()),
        n => (Some(user_texts[0].clone()), user_texts[n - 1].clone()),
    };

    let f_len = first_raw.as_deref().map_or(0, |s| s.chars().count());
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
    let first_user = first_raw.map(|f| {
        let (clean, cut) = sanitize_and_fit(&f, first_budget, keypools);
        was_truncated |= cut;
        clean
    });
    let (last_user, last_cut) = sanitize_and_fit(&last_raw, last_budget, keypools);
    was_truncated |= last_cut;

    PromptDigest {
        first_user,
        last_user,
        input_chars: input_chars.min(u32::MAX as usize) as u32,
        truncated: was_truncated || user_texts.len() > 2 || stripped_non_text,
    }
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

        // Fallback when no protocol plugin is installed: prompt_cache_key -> generic header -> "default"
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
        let d = build_prompt_digest(&single_turn, "openai", &pools);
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
        let d2 = build_prompt_digest(&secrets_req, "openai", &pools);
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
        let dm = build_prompt_digest(&multi_borrow_last, "openai", &pools);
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
        let db = build_prompt_digest(&multi_both, "openai", &pools);
        assert_eq!(
            db.first_user.as_deref().map(|s| s.chars().count()),
            Some(500)
        );
        assert_eq!(db.last_user.chars().count(), 1000);
        assert!(db.truncated);
    }

    #[test]
    fn on_outcome_error_classification_matches_spec() {
        for st in [401, 403, 429, 500, 502, 503, 504] {
            assert!(
                should_break_affinity(Some(st), None),
                "HTTP {st} 应打破亲和"
            );
        }
        for st in [400, 404, 413, 422] {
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
