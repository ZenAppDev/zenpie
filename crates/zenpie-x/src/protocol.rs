pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

pub const PASSTHROUGH_PROTOCOLS: &[&str] = &["embeddings", "rerank", "images", "videos"];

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

pub fn is_chat_protocol(raw: &str) -> bool {
    CHAT_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    PASSTHROUGH_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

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

pub fn normalize_protocol_list<S: AsRef<str>>(iter: impl IntoIterator<Item = S>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in iter {
        let norm = normalize_protocol(raw.as_ref());
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

pub fn protocols_from_supported_apis(supported_apis: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for api in supported_apis {
        if let Some(proto) = protocol_from_supported_api(api)
            && !out.iter().any(|existing| existing == proto)
        {
            out.push(proto.to_string());
        }
    }
    out
}

pub fn is_pure_passthrough_protocols<S: AsRef<str>>(protocols: &[S]) -> bool {
    let mut has_non_empty = false;
    for raw in protocols {
        let norm = normalize_protocol(raw.as_ref());
        if norm.is_empty() {
            continue;
        }
        has_non_empty = true;
        if CHAT_PROTOCOLS.contains(&norm.as_str()) {
            return false;
        }
    }
    has_non_empty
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
