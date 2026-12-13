//! 全工作区单一真源（SSOT）的推理协议标识归一化与 `supported_apis` 映射（docs/architecture/12-protocol-translation.md 的「协议表」一节）。
//!
//! 供 `zenpie-core`、`zenpie-gateway` 与 `zenpie-desktop` 共用，避免多处手工维护别名表而产生漂移。

/// 可经独占 `Slot::Protocol` 插件参与跨协议转换的 4 套对话生成协议规范 ID。
pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

/// 严格走同协议透传、不参与对话跨协议转换的非对话协议规范 ID。
pub const PASSTHROUGH_PROTOCOLS: &[&str] =
    &["embeddings", "rerank", "systemone", "images", "videos"];

/// 网关原生支持的全部规范协议 ID（`CHAT_PROTOCOLS` + `PASSTHROUGH_PROTOCOLS`）。
pub const STANDARD_PROTOCOLS: &[&str] = &[
    "openai_chat",
    "openai_responses",
    "anthropic",
    "gemini",
    "embeddings",
    "rerank",
    "systemone",
    "images",
    "videos",
];

/// 将协议名或常见别名归一化为网关规范协议 ID（去除首尾空白、大小写不敏感）。
pub fn normalize_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" | "chat_completions" => {
            "openai_chat".to_string()
        }
        "responses" | "openai_responses" | "openai-responses" => "openai_responses".to_string(),
        "anthropic" | "claude" | "anthropic_messages" | "anthropic-messages" | "messages" => {
            "anthropic".to_string()
        }
        "gemini" | "google" | "google_gemini" => "gemini".to_string(),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            "embeddings".to_string()
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => "rerank".to_string(),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            "systemone".to_string()
        }
        "images" | "image" | "images/generations" | "images/edits" => "images".to_string(),
        "videos" | "video" | "videos/generations" => "videos".to_string(),
        _ => lower,
    }
}

/// 判断协议是否属于 4 套对话生成协议（[`CHAT_PROTOCOLS`]）。
pub fn is_chat_protocol(raw: &str) -> bool {
    CHAT_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// 判断协议是否属于非对话同协议透传协议（[`PASSTHROUGH_PROTOCOLS`]）。
pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    PASSTHROUGH_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// 将模型目录中的 `supported_apis` 条目（如 `"chat.completions"`、`"/v1/responses"`、`"images/generations"`）
/// 映射为网关规范协议 ID；无法识别时返回 `None`。
pub fn protocol_from_supported_api(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("/v1beta/")
        .or_else(|| lower.strip_prefix("v1beta/"))
        .or_else(|| lower.strip_prefix("/v1/"))
        .or_else(|| lower.strip_prefix("v1/"))
        .unwrap_or(lower.as_str())
        .trim_matches('/');
    match stripped {
        "chat.completions" | "chat_completions" | "chat/completions" | "chat" | "openai_chat"
        | "openai-chat" => Some("openai_chat"),
        "responses" | "openai_responses" | "openai-responses" => Some("openai_responses"),
        "messages" | "anthropic" => Some("anthropic"),
        "generatecontent"
        | "streamgeneratecontent"
        | ":generatecontent"
        | ":streamgeneratecontent"
        | "gemini" => Some("gemini"),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            Some("embeddings")
        }
        "rerank" | "reranking" | "openai_rerank" | "openai-rerank" | "cohere_rerank"
        | "cohere-rerank" => Some("rerank"),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            Some("systemone")
        }
        "images" | "image" | "images/generations" | "images/edits" | "openai_images"
        | "openai-images" => Some("images"),
        "videos" | "video" | "videos/generations" | "openai_videos" | "openai-videos" => {
            Some("videos")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_chat_passthrough_and_media_protocols() {
        assert_eq!(normalize_protocol("openai"), "openai_chat");
        assert_eq!(normalize_protocol("Claude"), "anthropic");
        assert_eq!(normalize_protocol("google_gemini"), "gemini");
        assert_eq!(normalize_protocol("images/generations"), "images");
        assert_eq!(normalize_protocol("videos/generations"), "videos");
        assert!(is_chat_protocol("responses"));
        assert!(!is_chat_protocol("images"));
        assert!(is_passthrough_only_protocol("images"));
        assert!(is_passthrough_only_protocol("videos"));
        assert!(is_passthrough_only_protocol("rerank"));
        assert!(!is_passthrough_only_protocol("anthropic"));
    }

    #[test]
    fn maps_supported_apis_consistently() {
        assert_eq!(
            protocol_from_supported_api("/v1/chat/completions"),
            Some("openai_chat")
        );
        assert_eq!(
            protocol_from_supported_api("v1beta/:streamGenerateContent"),
            Some("gemini")
        );
        assert_eq!(
            protocol_from_supported_api("/v1/images/generations"),
            Some("images")
        );
        assert_eq!(protocol_from_supported_api("openai-videos"), Some("videos"));
        assert_eq!(protocol_from_supported_api("unknown_api"), None);
    }
}
