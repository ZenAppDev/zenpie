//! Canonical maker/vendor key mapping for `models.dev` catalog lookup.

use super::super::reasoning::is_openai_o_series;

pub(super) fn normalize_maker_catalog(vendor: &str) -> Option<&'static str> {
    let v = vendor.trim().to_ascii_lowercase();
    if v.is_empty() {
        return None;
    }
    if matches!(v.as_str(), "anthropic" | "claude") || v.starts_with("anthropic") {
        return Some("anthropic");
    }
    if v == "openai" || v.starts_with("openai-") {
        return Some("openai");
    }
    if matches!(
        v.as_str(),
        "google" | "gemini" | "google-ai-studio" | "google-vertex" | "vertex"
    ) || v.starts_with("google-")
        || v.starts_with("gemini-")
    {
        return Some("google");
    }
    if v == "deepseek" || v.starts_with("deepseek-") {
        return Some("deepseek");
    }
    if matches!(
        v.as_str(),
        "z-ai" | "zai" | "zhipu" | "zhipuai" | "glm" | "bigmodel"
    ) || v.starts_with("glm-")
        || v.starts_with("zhipu")
    {
        return Some("zhipuai");
    }
    if v == "minimax" || v.starts_with("minimax-") {
        return Some("minimax");
    }
    if matches!(v.as_str(), "moonshot" | "moonshotai" | "kimi") || v.starts_with("moonshot") {
        return Some("moonshotai");
    }
    if matches!(v.as_str(), "qwen" | "alibaba" | "alibaba-cn" | "dashscope")
        || v.starts_with("alibaba")
        || v.starts_with("qwen")
    {
        return Some("alibaba");
    }
    if matches!(v.as_str(), "x-ai" | "xai" | "grok") {
        return Some("xai");
    }
    if matches!(v.as_str(), "xiaomi" | "mimo") {
        return Some("xiaomi");
    }
    if matches!(v.as_str(), "bytedance" | "volcengine" | "ark" | "doubao")
        || v.starts_with("volcengine")
    {
        return Some("volcengine");
    }
    if matches!(v.as_str(), "stepfun" | "step") {
        return Some("stepfun");
    }
    if matches!(v.as_str(), "meta" | "meta-models" | "meta-contributor") || v.starts_with("meta-") {
        return Some("meta");
    }
    if v == "upstage" || v.starts_with("upstage-") {
        return Some("upstage");
    }
    if v == "mistral" || v == "mistralai" || v.starts_with("mistral-") {
        return Some("mistral");
    }
    if v == "cohere" || v.starts_with("cohere-") {
        return Some("cohere");
    }
    if v == "perplexity" || v.starts_with("perplexity-") {
        return Some("perplexity");
    }
    if matches!(v.as_str(), "nova" | "amazon" | "amazon-bedrock") || v.starts_with("nova-") {
        return Some("nova");
    }
    if v == "inception" || v.starts_with("inception-") {
        return Some("inception");
    }
    None
}

pub(super) fn infer_maker_from_bare(bare: &str) -> Option<&'static str> {
    if bare.contains("claude") || bare.starts_with("fable-") || bare.starts_with("mythos-") {
        return Some("anthropic");
    }
    if bare.starts_with("gpt-") || bare.starts_with("codex-") || is_openai_o_series(bare) {
        return Some("openai");
    }
    if bare.starts_with("gemini-") {
        return Some("google");
    }
    if bare.starts_with("deepseek-") {
        return Some("deepseek");
    }
    if bare.starts_with("glm-") {
        return Some("zhipuai");
    }
    if bare.starts_with("minimax-") {
        return Some("minimax");
    }
    if bare.starts_with("kimi-") {
        return Some("moonshotai");
    }
    if bare.starts_with("qwen") || bare.starts_with("qwq") || bare.starts_with("qvq") {
        return Some("alibaba");
    }
    if bare.starts_with("grok-") {
        return Some("xai");
    }
    if bare.starts_with("mimo-") {
        return Some("xiaomi");
    }
    if bare.starts_with("doubao-") {
        return Some("volcengine");
    }
    if bare.starts_with("step-") {
        return Some("stepfun");
    }
    if bare.starts_with("muse-") {
        return Some("meta");
    }
    if bare.starts_with("solar-") {
        return Some("upstage");
    }
    if bare.starts_with("codestral-")
        || bare.starts_with("ministral-")
        || bare.starts_with("magistral-")
        || bare.starts_with("mistral-")
        || bare.starts_with("pixtral-")
        || bare.starts_with("devstral-")
    {
        return Some("mistral");
    }
    if bare.starts_with("command-") {
        return Some("cohere");
    }
    if bare.starts_with("sonar-") {
        return Some("perplexity");
    }
    if bare.starts_with("nova-") {
        return Some("nova");
    }
    if bare.starts_with("mercury-") {
        return Some("inception");
    }
    None
}

pub(super) fn maker_catalog_keys(maker: &str) -> &'static [&'static str] {
    match maker {
        "anthropic" => &["anthropic"],
        "openai" => &["openai"],
        "google" => &["google", "google-vertex"],
        "deepseek" => &["deepseek"],
        "zhipuai" => &["zhipuai", "zai", "zhipuai-coding-plan"],
        "minimax" => &["minimax", "minimax-cn"],
        "moonshotai" => &["moonshotai", "moonshotai-cn"],
        "alibaba" => &["alibaba", "alibaba-cn"],
        "xai" => &["xai"],
        "xiaomi" => &["xiaomi"],
        "volcengine" => &["volcengine", "bytedance"],
        "stepfun" => &["stepfun"],
        "meta" => &["meta", "meta-models", "meta-contributor"],
        "upstage" => &["upstage"],
        "mistral" => &["mistral"],
        "cohere" => &["cohere"],
        "perplexity" => &["perplexity"],
        "nova" => &["nova", "amazon-bedrock"],
        "inception" => &["inception"],
        _ => &[],
    }
}

/// Build ordered vendor catalog keys combining canonical maker aliases and dynamic explicit
/// vendor prefixes so any un-hardcoded `<vendor>/<model>` in `models.dev` matches automatically.
pub(super) fn build_vendor_catalog_keys(
    explicit_vendor: Option<&str>,
    makers: &[&'static str],
) -> Vec<String> {
    let mut keys = Vec::new();
    let push_uniq = |list: &mut Vec<String>, val: &str| {
        if !val.is_empty() && !list.iter().any(|existing| existing == val) {
            list.push(val.to_string());
        }
    };
    for maker in makers {
        for &k in maker_catalog_keys(maker) {
            push_uniq(&mut keys, k);
        }
    }
    if let Some(ev) = explicit_vendor {
        let ev_lower = ev.trim().to_ascii_lowercase();
        push_uniq(&mut keys, &ev_lower);
        for suffix in ["-models", "-contributor", "-ai", "-labs"] {
            if let Some(head) = ev_lower.strip_suffix(suffix) {
                push_uniq(&mut keys, head);
            }
        }
    }
    keys
}
