//! 基础通用推理协议标识归一化与 `supported_apis` 映射（docs/architecture/12-protocol-translation.md）。
//!
//! 仅保留通用开放标准协议与通用形态归一化；厂商专有端点与别名（如 `systemone` / `jev` / `cohere_rerank`）
//! 全部由 `Slot::Protocol` 与 `Slot::Provider` 插件在运行时动态声明。

/// 标准对话生成协议规范 ID。
pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

/// 通用同协议透传协议规范 ID（不含厂商专有协议）。
pub const PASSTHROUGH_PROTOCOLS: &[&str] = &["embeddings", "rerank", "images", "videos"];

/// 通用标准规范协议 ID（`CHAT_PROTOCOLS` + `PASSTHROUGH_PROTOCOLS`）。
pub const STANDARD_PROTOCOLS: &[&str] = &[
    "openai_chat",
    "openai_responses",
    "anthropic",
    "gemini",
    "embeddings",
    "rerank",
    "images",
    "videos",
];

/// 将常见标准协议名归一化为规范协议 ID（去除首尾空白、大小写不敏感；未知/自定义协议保持原小写 ID）。
pub fn normalize_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" | "chat_completions" => {
            "openai_chat".to_string()
        }
        "responses" | "openai_responses" | "openai-responses" => "openai_responses".to_string(),
        "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => {
            "anthropic".to_string()
        }
        "gemini" => "gemini".to_string(),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            "embeddings".to_string()
        }
        "rerank" | "reranking" | "openai_rerank" => "rerank".to_string(),
        "images" | "image" | "images/generations" | "images/edits" => "images".to_string(),
        "videos" | "video" | "videos/generations" => "videos".to_string(),
        _ => lower,
    }
}

/// 判断协议是否属于标准对话生成协议（[`CHAT_PROTOCOLS`]）。
pub fn is_chat_protocol(raw: &str) -> bool {
    CHAT_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// 判断协议是否属于通用非对话同协议透传协议（[`PASSTHROUGH_PROTOCOLS`]）。
pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    PASSTHROUGH_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// 将标准 `supported_apis` 条目（如 `"chat.completions"`、`"/v1/responses"`、`"images/generations"`）
/// 映射为规范协议 ID；无法识别时返回 `None`（厂商专有别名由协议表动态解析）。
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
        "rerank" | "reranking" | "openai_rerank" | "openai-rerank" => Some("rerank"),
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
        assert_eq!(normalize_protocol("anthropic_messages"), "anthropic");
        assert_eq!(normalize_protocol("gemini"), "gemini");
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
