//! 推理路由上下文提取、两步按需脱敏摘要与结果分类辅助。
//!
//! 严格遵守零提问原文落盘与日志隔离红线：本模块内任何函数都不把提问文本写入日志或磁盘。

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zenpie_api::RouteDecisionTrace;
use zenpie_host::bus::ErrorCode;
use zenpie_host::wasm::{HostKeyPools, KeyPoolRegistry};

/// 6 家 Agent 客户端的显式会话请求头（大小写不敏感，按提取优先级排序）。
pub(crate) const SESSION_HEADERS: &[&str] = &[
    "session_id",
    "session-id",
    "x-session-id",
    "x-claude-code-session-id",
    "x-opencode-session",
    "x-session-affinity",
];

/// `prompt_digest` 首末两条用户消息合并后的 UTF-8 字符总上限。
pub(crate) const MAX_DIGEST_CHARS: usize = 1500;
/// 多轮对话时 `first_user` 的保底字符上限。
const FIRST_USER_BASE_BUDGET: usize = 500;
/// 多轮对话时 `last_user` 的保底字符上限。
const LAST_USER_BASE_BUDGET: usize = 1000;
/// 防跨截断边界凭据泄露的前瞻窗口（UTF-8 字符数）。
const REDACT_LOOKAHEAD_CHARS: usize = 256;

/// Step 1 常数开销提取出的路由特征（不构造 `PromptDigest`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouteFeatures {
    /// 原始或回退会话标识（仅进程内组合 `session_key` 用，不入日志）。
    pub(crate) raw_session_id: String,
    /// 传给路由插件的确定性定长会话键：`sk_<32-hex>`。
    pub(crate) session_key: String,
    /// 第一条纯用户文本消息的 SHA-256 前 16 位小写十六进制；无用户文本时为空串。
    pub(crate) first_user_hash: String,
    /// 消息（含嵌套 `tool_result`）中是否包含图片块。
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

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 无碰撞确定性会话键：长度前缀规范编码 `(caller_key_id, requested_model, session_id)` → `sk_<32-hex>`。
pub(crate) fn build_session_key(
    caller_key_id: &str,
    requested_model: &str,
    session_id: &str,
) -> String {
    let mut h = Sha256::new();
    for part in [caller_key_id, requested_model, session_id] {
        h.update(part.len().to_string().as_bytes());
        h.update(b":");
        h.update(part.as_bytes());
        h.update(b"|");
    }
    let digest = h.finalize();
    format!("sk_{}", hex_lower(&digest[..16]))
}

/// 从 `metadata.user_id` 中提取会话片段；纯静态用户 ID 返回 `None`。
pub(crate) fn extract_session_from_user_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 形态 A：内嵌 JSON 字符串（如 {"device_id":"...","session_id":"..."}）
    if trimmed.starts_with('{') {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
            return None;
        };
        return map
            .get("session_id")
            .or_else(|| map.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    // 形态 B：复合串中包含 `session_<token>`（如 user_<hex>_account_<uuid>_session_<uuid>）
    let bytes = trimmed.as_bytes();
    let needle = "session_";
    let mut search_from = 0usize;
    while let Some(rel) = trimmed[search_from..].find(needle) {
        let idx = search_from + rel;
        let boundary_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        if boundary_ok {
            let start = idx + needle.len();
            let mut end = start;
            while end < bytes.len() {
                let b = bytes[end];
                if b == b'_' {
                    let rest = &trimmed[end + 1..];
                    if rest.starts_with("account_")
                        || rest.starts_with("user_")
                        || rest.starts_with("device_")
                    {
                        break;
                    }
                    end += 1;
                } else if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-') {
                    end += 1;
                } else {
                    break;
                }
            }
            let token = trimmed[idx..end].trim_end_matches('_');
            if token.len() > needle.len() {
                return Some(token.to_string());
            }
        }
        search_from = idx + needle.len();
    }
    // 形态 C：纯静态用户 ID 不单独当作会话 ID
    None
}

fn collect_system_segments<'a>(request: &'a Value, protocol: &str) -> Vec<&'a str> {
    let mut segs = Vec::new();
    if protocol == "anthropic" {
        match request.get("system") {
            Some(Value::String(s)) if !s.is_empty() => segs.push(s.as_str()),
            Some(Value::Array(blocks)) => {
                for b in blocks {
                    match b {
                        Value::String(s) if !s.is_empty() => segs.push(s.as_str()),
                        Value::Object(_)
                            if b.get("type").and_then(Value::as_str) == Some("text") =>
                        {
                            if let Some(t) = b
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                segs.push(t);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        return segs;
    }
    if let Some(messages) = request.get("messages").and_then(Value::as_array) {
        for msg in messages {
            let role = msg.get("role").and_then(Value::as_str).unwrap_or_default();
            if role != "system" && role != "developer" {
                continue;
            }
            match msg.get("content") {
                Some(Value::String(s)) if !s.is_empty() => segs.push(s.as_str()),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        let ty = part.get("type").and_then(Value::as_str);
                        if matches!(ty, Some("text" | "input_text"))
                            && let Some(t) = part
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        {
                            segs.push(t);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    segs
}

fn is_image_block_type(ty: Option<&str>) -> bool {
    matches!(ty, Some("image" | "image_url" | "input_image"))
}

fn array_has_images(blocks: &[Value]) -> bool {
    for block in blocks {
        let ty = block.get("type").and_then(Value::as_str);
        if is_image_block_type(ty) {
            return true;
        }
        if ty == Some("tool_result")
            && let Some(nested) = block.get("content").and_then(Value::as_array)
            && array_has_images(nested)
        {
            return true;
        }
    }
    false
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
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }
}

fn detect_compact(system_segments: &[&str], last_user_text: &str) -> bool {
    const SYSTEM_PHRASES: &[&str] = &[
        "tasked with summarizing conversations",
        "detailed summary of the conversation so far",
        "summarize the conversation so far",
        "summary of the conversation so far",
        "context compaction",
        "conversation compaction",
        "压缩对话上下文",
        "会话摘要压缩",
    ];
    for seg in system_segments {
        let lower = seg.to_ascii_lowercase();
        if SYSTEM_PHRASES.iter().any(|p| lower.contains(p)) {
            return true;
        }
    }
    let trimmed = last_user_text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let head: String = trimmed.chars().take(128).collect();
    let head_lower = head.to_ascii_lowercase();
    if head_lower.contains("create a detailed summary of the conversation so far") {
        return true;
    }
    if head_lower.starts_with("<compact_instructions>")
        || head_lower.starts_with("<context-compaction>")
        || head_lower.starts_with("[compact]")
    {
        return true;
    }
    let trimmed_lower = trimmed.to_ascii_lowercase();
    trimmed_lower == "/compact" || trimmed_lower.starts_with("/compact ")
}

/// Step 1 轻量特征提取：零文本拼接拷贝、零正则打码。
pub(crate) fn extract_route_features(
    request: &Value,
    headers: &HeaderMap,
    protocol: &str,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    let system_segments = collect_system_segments(request, protocol);
    let system_first_segment = system_segments.first().copied().unwrap_or("");

    let mut has_images = false;
    let mut first_user_text: Option<String> = None;
    let mut last_user_text: Option<String> = None;

    if let Some(messages) = request.get("messages").and_then(Value::as_array) {
        for msg in messages {
            if !has_images
                && let Some(blocks) = msg.get("content").and_then(Value::as_array)
                && array_has_images(blocks)
            {
                has_images = true;
            }
            if msg.get("role").and_then(Value::as_str) == Some("user")
                && let Some(text) = extract_pure_text(msg.get("content"))
            {
                if first_user_text.is_none() {
                    first_user_text = Some(text.clone());
                }
                last_user_text = Some(text);
            }
        }
    }

    let first_user_ref = first_user_text.as_deref().unwrap_or("");
    let last_user_ref = last_user_text.as_deref().unwrap_or("");

    let first_user_hash = if first_user_ref.is_empty() {
        String::new()
    } else {
        let digest = Sha256::digest(first_user_ref.as_bytes());
        hex_lower(&digest[..8])
    };

    let is_compact = detect_compact(&system_segments, last_user_ref);

    // 三级优先级提取原始会话 ID
    let explicit_body = request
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
        .or_else(|| {
            request
                .pointer("/metadata/user_id")
                .and_then(Value::as_str)
                .and_then(extract_session_from_user_id)
        });

    let explicit_header = || {
        SESSION_HEADERS.iter().find_map(|name| {
            headers
                .get(*name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
    };

    let raw_session_id = explicit_body.or_else(explicit_header).unwrap_or_else(|| {
        let mut h = Sha256::new();
        h.update(system_first_segment.as_bytes());
        h.update([0u8]);
        h.update(first_user_ref.as_bytes());
        let digest = h.finalize();
        format!("pfx_{}", hex_lower(&digest[..8]))
    });

    let session_key = build_session_key(caller_key_id, requested_model, &raw_session_id);

    RouteFeatures {
        raw_session_id,
        session_key,
        first_user_hash,
        has_images,
        is_compact,
    }
}

/// 透传协议（`embeddings` / `rerank` / `systemone`）的常数开销路由特征：
/// 跳过一切聊天消息扫描（不访问 `messages` / `system`），`first_user_hash` 置空，`has_images` 与 `is_compact` 固定为 `false`。
pub(crate) fn passthrough_route_features(
    headers: &HeaderMap,
    caller_key_id: &str,
    requested_model: &str,
) -> RouteFeatures {
    let raw_session_id = SESSION_HEADERS
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "passthrough".to_string());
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

/// Step 2 按需构造 `PromptDigest`：剥离图片与工具块、1500 字符弹性分配、前瞻防边界泄密双层打码。
pub(crate) fn build_prompt_digest(
    request: &Value,
    protocol: &str,
    keypools: &HostKeyPools,
) -> PromptDigest {
    let system_segments = collect_system_segments(request, protocol);
    let mut input_chars: usize = system_segments.iter().map(|s| s.chars().count()).sum();
    let mut stripped_non_text = false;
    let mut user_texts: Vec<String> = Vec::new();

    if let Some(messages) = request.get("messages").and_then(Value::as_array) {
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
                if !(protocol != "anthropic" && matches!(role, "system" | "developer")) {
                    // OpenAI system/developer 已在 system_segments 统计过，避免重复计数
                    input_chars = input_chars.saturating_add(text.chars().count());
                }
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
    fn session_extraction_priority_and_static_user_id_rejection() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("hdr-sess-1"));
        headers.insert(
            "x-claude-code-session-id",
            HeaderValue::from_static("hdr-claude-2"),
        );

        // 1. prompt_cache_key 最高优先
        let req = json!({
            "prompt_cache_key": "cache-key-1",
            "metadata": {"session_id": "meta-s", "user_id": "session_u"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "openai", "k1", "m1");
        assert_eq!(f.raw_session_id, "cache-key-1");

        // 2. prompt_cache_key 为 bool false（Zed 显式关闭）时降级到 metadata.session_id
        let req = json!({
            "prompt_cache_key": false,
            "metadata": {"session_id": "meta-sess-2", "user_id": "session_u"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "openai", "k1", "m1");
        assert_eq!(f.raw_session_id, "meta-sess-2");

        // 3a. metadata.user_id 为 JSON 含 session_id
        let req = json!({
            "metadata": {"user_id": "{\"device_id\":\"d1\",\"session_id\":\"json-s1\"}"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "anthropic", "k1", "m1");
        assert_eq!(f.raw_session_id, "json-s1");

        // 3b. metadata.user_id 为 JSON 但仅含静态 device_id：拒绝，落入请求头
        let req = json!({
            "metadata": {"user_id": "{\"device_id\":\"d1\"}"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "anthropic", "k1", "m1");
        assert_eq!(f.raw_session_id, "hdr-sess-1");

        // 3c. metadata.user_id 复合串含 session_ 段
        let req = json!({
            "metadata": {"user_id": "user_aa_account_bb_session_cc-11"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "anthropic", "k1", "m1");
        assert_eq!(f.raw_session_id, "session_cc-11");

        // 3d. 纯静态 user_id 绝不当作会话 ID，落入请求头
        let req = json!({
            "metadata": {"user_id": "user_12345"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let f = extract_route_features(&req, &headers, "anthropic", "k1", "m1");
        assert_eq!(f.raw_session_id, "hdr-sess-1");

        // 4. 请求头优先级：session_id > session-id > x-session-id > x-claude-code-session-id
        let mut h2 = HeaderMap::new();
        h2.insert("X-Claude-Code-Session-Id", HeaderValue::from_static("cc-9"));
        let req = json!({"messages": [{"role": "user", "content": "hi"}]});
        let f = extract_route_features(&req, &h2, "anthropic", "k1", "m1");
        assert_eq!(f.raw_session_id, "cc-9");

        // 5. 无显式会话字段时退回稳定前缀指纹 pfx_<16-hex>
        let empty_headers = HeaderMap::new();
        let req_a = json!({
            "system": "sys prompt",
            "messages": [
                {"role": "user", "content": "first question"},
                {"role": "assistant", "content": "ans"},
                {"role": "user", "content": "follow up"}
            ]
        });
        let req_b = json!({
            "system": "sys prompt",
            "messages": [{"role": "user", "content": "first question"}]
        });
        let fa = extract_route_features(&req_a, &empty_headers, "anthropic", "k1", "m1");
        let fb = extract_route_features(&req_b, &empty_headers, "anthropic", "k1", "m1");
        assert!(fa.raw_session_id.starts_with("pfx_"));
        assert_eq!(fa.raw_session_id.len(), 20);
        assert_eq!(fa.raw_session_id, fb.raw_session_id);
        assert_eq!(fa.first_user_hash, fb.first_user_hash);
        assert_eq!(fa.first_user_hash.len(), 16);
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
    fn protocol_parsing_multimodal_images_and_compaction_boundaries() {
        let headers = HeaderMap::new();

        // Anthropic: role=user 纯 tool_result 轮不污染 first_user_hash，嵌套在 tool_result 中的 image 置位 has_images
        let anthropic_req = json!({
            "system": [{"type": "text", "text": "You are a coding assistant."}],
            "messages": [
                {"role": "user", "content": [{"type": "tool_result", "content": [{"type": "image", "source": {}}]}]},
                {"role": "user", "content": [{"type": "text", "text": "fix bug in router"}]}
            ]
        });
        let f = extract_route_features(&anthropic_req, &headers, "anthropic", "k1", "m1");
        assert!(f.has_images);
        assert!(!f.is_compact);
        let expected_hash = hex_lower(&Sha256::digest(b"fix bug in router")[..8]);
        assert_eq!(f.first_user_hash, expected_hash);

        // OpenAI: 普通文本包含 "image_url" 字面量不误判 has_images；结构化 image_url 命中
        let text_only = json!({
            "messages": [
                {"role": "system", "content": "Be concise."},
                {"role": "user", "content": "In docs, image_url is used for vision and tasked with summarizing conversations is a phrase."}
            ]
        });
        let f_text = extract_route_features(&text_only, &headers, "openai", "k1", "m1");
        assert!(!f_text.has_images, "普通文本字面量不能触发 has_images");
        assert!(!f_text.is_compact, "正文讨论压缩短语不能误触发 is_compact");

        let with_img = json!({
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "look"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}}
                ]
            }]
        });
        assert!(extract_route_features(&with_img, &headers, "openai", "k1", "m1").has_images);

        // is_compact 正向命中：系统压缩模板 & 末条 /compact
        let compact_sys = json!({
            "system": "You are tasked with summarizing conversations accurately.",
            "messages": [{"role": "user", "content": "go"}]
        });
        assert!(extract_route_features(&compact_sys, &headers, "anthropic", "k1", "m1").is_compact);

        let compact_cmd = json!({
            "messages": [{"role": "user", "content": "  /compact focus on tests"}]
        });
        assert!(extract_route_features(&compact_cmd, &headers, "openai", "k1", "m1").is_compact);
    }

    #[test]
    fn prompt_digest_budget_allocation_and_boundary_secret_redaction() {
        let pools = HostKeyPools::default();
        pools.insert(
            "router-core",
            "jev-main",
            PoolConfig::default(),
            vec![(KeySlot::new(KeyId(1)), "custom-pool-secret-xyz".into())],
            Arc::new(SystemClock),
        );

        // 单轮：first_user 为 None，last_user 独享 1500 字符；中文 UTF-8 边界安全；跨 1500 边界凭据零残留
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

        // 全 5 类凭据打码 + 常规单词不被误杀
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

        // 多轮互补借用：first=300, last=1400 -> first=300, last=1200 (总计 1500)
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

        // 多轮双超长：first=800, last=1200 -> first=500, last=1000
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
