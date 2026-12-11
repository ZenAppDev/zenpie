//! 模型推理强度（Reasoning Effort）阶梯归一化、厂商分类器与离线能力兜底矩阵。

use std::collections::BTreeSet;

use serde_json::Value;

/// Canonical reasoning effort ladder ordered from lowest to highest intensity (Magpie + OpenCode).
pub(crate) const EFFORT_ORDER: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// Whether `raw` is a valid canonical reasoning effort level.
pub(crate) fn is_canonical_effort(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    EFFORT_ORDER.contains(&norm.as_str())
}

fn effort_rank(level: &str) -> Option<usize> {
    EFFORT_ORDER.iter().position(|&e| e == level)
}

/// Normalize, deduplicate, and sort a reasoning effort list according to [`EFFORT_ORDER`].
/// Strips empty values and `"default"` (which represents unset/provider default).
pub(crate) fn normalize_effort_list(raw: &[String]) -> Vec<String> {
    let mut canonical: Vec<(usize, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if norm.is_empty() || norm == "default" {
            continue;
        }
        if let Some(rank) = effort_rank(&norm)
            && seen.insert(norm.clone())
        {
            canonical.push((rank, norm));
        }
    }
    canonical.sort_by_key(|(rank, _)| *rank);
    canonical.into_iter().map(|(_, s)| s).collect()
}

/// Clamp `desired` effort onto the closest level supported in `supported`.
/// On ties, prefers the lower (safer) effort level.
pub(crate) fn clamp_effort(desired: &str, supported: &[String]) -> Option<String> {
    if supported.is_empty() {
        return None;
    }
    let norm = desired.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "default" {
        return None;
    }
    if supported.iter().any(|s| s == &norm) {
        return Some(norm);
    }
    if norm == "off" && supported.iter().any(|s| s == "none") {
        return Some("none".to_string());
    }
    if norm == "none" && supported.iter().any(|s| s == "off") {
        return Some("off".to_string());
    }
    let want_rank = effort_rank(&norm)?;
    let mut best: Option<(usize, usize, &str)> = None;
    for candidate in supported {
        let Some(rank) = effort_rank(candidate) else {
            continue;
        };
        let dist = want_rank.abs_diff(rank);
        match best {
            None => best = Some((dist, rank, candidate.as_str())),
            Some((best_dist, best_rank, _))
                if dist < best_dist || (dist == best_dist && rank < best_rank) =>
            {
                best = Some((dist, rank, candidate.as_str()));
            }
            _ => {}
        }
    }
    best.map(|(_, _, s)| s.to_string())
}

pub(crate) fn capabilities_has_reasoning(capabilities: &Option<Value>) -> bool {
    capabilities
        .as_ref()
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(true)
}

pub(crate) fn capabilities_disables_reasoning(capabilities: &Option<Value>) -> bool {
    capabilities
        .as_ref()
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(false)
}

fn strip_relay_and_bedrock_prefix(model_id: &str) -> String {
    let mut s = model_id.trim().to_ascii_lowercase();
    if s.starts_with('[')
        && let Some(end) = s.find(']')
    {
        let tail = s[end + 1..].trim();
        if !tail.is_empty() {
            s = tail.to_string();
        }
    }
    let tail = s.rsplit_once('/').map_or(s.as_str(), |(_, t)| t).trim();
    for bedrock_prefix in [
        "us.anthropic.",
        "eu.anthropic.",
        "apac.anthropic.",
        "global.anthropic.",
        "anthropic.",
    ] {
        if let Some(rest) = tail.strip_prefix(bedrock_prefix)
            && !rest.is_empty()
        {
            return rest.to_string();
        }
    }
    tail.to_string()
}

pub(super) fn bare_model_id(model_id: &str) -> String {
    strip_relay_and_bedrock_prefix(model_id)
}

fn parse_claude_version(bare: &str) -> Option<(u32, u32)> {
    if !bare.contains("claude") {
        return None;
    }
    let tokens: Vec<&str> = bare
        .split(['-', '_', '@', ':'])
        .filter(|t| !t.is_empty())
        .collect();
    for (idx, tok) in tokens.iter().enumerate() {
        if let Some((maj_s, min_s)) = tok.split_once('.') {
            let min_head = min_s.split('.').next().unwrap_or(min_s);
            if let (Ok(maj), Ok(min)) = (maj_s.parse::<u32>(), min_head.parse::<u32>())
                && (3..=9).contains(&maj)
                && min <= 99
            {
                return Some((maj, min));
            }
        }
        if tok.len() == 1
            && let Ok(maj) = tok.parse::<u32>()
            && (3..=9).contains(&maj)
        {
            if let Some(next) = tokens.get(idx + 1)
                && next.len() <= 2
                && let Ok(min) = next.parse::<u32>()
            {
                return Some((maj, min));
            }
            return Some((maj, 0));
        }
    }
    None
}

fn parse_two_part_version(rest: &str) -> Option<(u32, u32)> {
    let mut parts = rest.split(['.', '-', '_', '@', ':']);
    let maj = parts.next()?.parse::<u32>().ok()?;
    let min = parts
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    Some((maj, min))
}

/// Whether `model_id` is in the Claude 4.6 family (`4-6` / `4.6`), which rejects
/// `output_config.effort = "xhigh"` with HTTP 400.
pub(crate) fn is_claude_4_6_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    parse_claude_version(&bare) == Some((4, 6))
}

/// Whether `model_id` is Claude Sonnet 5.5 (`between_tools` off semantics).
pub(crate) fn is_claude_sonnet_5_5_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    bare.contains("sonnet") && parse_claude_version(&bare) == Some((5, 5))
}

/// Whether `model_id` is an Anthropic model that cannot disable thinking (`claude-opus-5.5`, `fable-5*`, `mythos-5*`).
pub(crate) fn is_claude_always_thinking_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    (bare.contains("opus") && parse_claude_version(&bare) == Some((5, 5)))
        || bare.starts_with("fable-5")
        || bare.starts_with("mythos-5")
}

/// Whether `model_id` is an adaptive OpenAI model (`gpt-5.1*`, `gpt-5.2*`, `gpt-5.3*`,
/// `gpt-6*`, plus `gpt-5.3/5.4/5.5-codex`, excluding earlier `-codex` / `-pro` / `-chat` / `astra`
/// variants) that accepts `"reasoning_effort": "none"`.
pub(crate) fn is_openai_adaptive_none_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    let Some(rest) = bare.strip_prefix("gpt-") else {
        return false;
    };
    if bare
        .split(['-', '_'])
        .any(|seg| matches!(seg, "pro" | "chat" | "astra"))
        || bare.starts_with("gpt-6.1-sol")
        || bare.starts_with("gpt-6.2-sol")
    {
        return false;
    }
    let is_codex = bare.split(['-', '_']).any(|seg| seg == "codex");
    let ver_token = rest.split(['-', '_']).next().unwrap_or_default();
    if let Some((maj_s, min_s)) = ver_token.split_once('.') {
        let min_head = min_s.split('.').next().unwrap_or(min_s);
        if let (Ok(maj), Ok(min)) = (maj_s.parse::<u32>(), min_head.parse::<u32>()) {
            if is_codex {
                return maj == 5 && (3..=5).contains(&min);
            }
            return maj >= 6 || (maj == 5 && min >= 1);
        }
        false
    } else {
        !is_codex && ver_token.parse::<u32>().is_ok_and(|maj| maj >= 6)
    }
}

pub(super) fn protocol_from_supported_api(raw: &str) -> Option<&'static str> {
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
        _ => None,
    }
}

fn derive_protocols_from_supported_apis(supported_apis: &[String]) -> Vec<String> {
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

pub(super) fn is_pure_passthrough_protocols(protocols: &[String]) -> bool {
    let mut has_any = false;
    for p in protocols {
        let norm = crate::gateway::protocol::normalize_protocol(p);
        if norm.is_empty() {
            continue;
        }
        if !zenpie_core::router::is_passthrough_only_protocol(&norm) {
            return false;
        }
        has_any = true;
    }
    has_any
}

/// Reconcile `protocols` with `supported_apis` (14-protocol-translation.md §2.2):
/// - If `supported_apis` recognizes >= 1 protocol and ALL belong to `PASSTHROUGH_PROTOCOLS`
///   (no `CHAT_PROTOCOLS`), replace `protocols` with ONLY those passthrough protocols (stripping
///   default `"openai"` / `"openai_chat"`).
/// - If `supported_apis` includes chat + passthrough (or chat only), keep existing `protocols`
///   (seeding from `fallback_protocols` or `["openai"]` when empty) and append any missing
///   normalized protocols (preserving `"responses"` -> `"openai_responses"` promotion).
pub(super) fn reconcile_model_protocols(
    protocols: &mut Vec<String>,
    supported_apis: &[String],
    fallback_protocols: &[String],
) {
    let derived = derive_protocols_from_supported_apis(supported_apis);
    if !derived.is_empty()
        && derived
            .iter()
            .all(|p| zenpie_core::router::is_passthrough_only_protocol(p))
    {
        *protocols = derived;
        return;
    }
    if protocols.is_empty() && !derived.is_empty() {
        *protocols = if fallback_protocols.is_empty() {
            vec!["openai".into()]
        } else {
            fallback_protocols.to_vec()
        };
    }
    for dp in derived {
        if !protocols
            .iter()
            .any(|existing| crate::gateway::protocol::normalize_protocol(existing) == dp)
        {
            protocols.push(dp);
        }
    }
}

/// Whether `model_id` supports Gemini 3+ `thinkingLevel` rather than 2.x `thinkingBudget`.
pub(crate) fn is_gemini_3_or_newer(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    let Some(rest) = bare.strip_prefix("gemini-") else {
        return false;
    };
    let num_token: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    num_token.parse::<u32>().is_ok_and(|major| major >= 3)
}

/// Whether `model_id` is Gemini 4 Neon / Hydrogen, which natively supports `thinkingLevel = "xhigh"`.
pub(crate) fn is_gemini_4_xhigh_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    bare.starts_with("gemini-4-neon") || bare.starts_with("gemini-4-hydrogen")
}

/// Whether `model_id` is GLM 5.2+ (5.2, 5.3, 5.4, 6.x), which accepts discrete effort levels
/// alongside `thinking: {type: "enabled"}` (rather than adaptive thinking).
pub(crate) fn is_glm_effort_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    let Some(rest) = bare.strip_prefix("glm-") else {
        return false;
    };
    parse_two_part_version(rest).is_some_and(|(maj, min)| maj > 5 || (maj == 5 && min >= 2))
}

/// Whether `model_id` is GLM 5.3+ (5.3, 5.4, 6.x), which cannot disable thinking.
pub(crate) fn is_glm_always_thinking_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    let Some(rest) = bare.strip_prefix("glm-") else {
        return false;
    };
    parse_two_part_version(rest).is_some_and(|(maj, min)| maj > 5 || (maj == 5 && min >= 3))
}

/// Whether `model_id` is a MiniMax always-thinking model (`M2*`, `M3.1*`, `M4*`) that rejects
/// `thinking.type = "disabled"` on Anthropic-compatible endpoints (base `MiniMax-M3` supports off).
pub(crate) fn is_minimax_fixed_thinking_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    bare.starts_with("minimax-m2")
        || bare.starts_with("minimax-m3.1")
        || bare.starts_with("minimax-m3-1")
        || bare.starts_with("minimax-m4")
}

/// Whether `model_id` uses Anthropic adaptive thinking (`thinking: {type: "adaptive"}` + `output_config.effort`)
/// rather than legacy fixed `budget_tokens` or GLM's `thinking: {type: "enabled"}` + `output_config.effort`.
pub(crate) fn is_anthropic_adaptive_model(model_id: &str) -> bool {
    let bare = bare_model_id(model_id);
    if bare.starts_with("fable-5") || bare.starts_with("mythos-5") {
        return true;
    }
    if let Some((maj, min)) = parse_claude_version(&bare) {
        return maj >= 5 || (maj == 4 && min >= 6);
    }
    if let Some(rest) = bare.strip_prefix("minimax-m")
        && let Some((maj, min)) = parse_two_part_version(rest)
    {
        return maj >= 4 || (maj == 3 && min >= 1);
    }
    false
}

pub(super) fn is_openai_o_series(bare: &str) -> bool {
    let bytes = bare.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'o' || !bytes[1].is_ascii_digit() {
        return false;
    }
    bytes.len() == 2 || matches!(bytes[2], b'-' | b'.' | b'_')
}

pub(super) fn efforts_vec(levels: &[&str]) -> Vec<String> {
    levels.iter().map(|s| (*s).to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OfflineReasoningProfile {
    /// Known reasoning model with its discrete effort ladder (empty = fixed/levelless reasoning).
    Reasoning(Vec<String>),
    /// Known non-reasoning model.
    NonReasoning,
}

/// Offline maker-aligned reasoning profile derived from models.dev v2 + OpenCode + Magpie.
/// Returns `None` for genuinely unknown/custom model IDs.
pub(super) fn offline_reasoning_profile(model_id: &str) -> Option<OfflineReasoningProfile> {
    let bare = bare_model_id(model_id);
    if bare.is_empty() {
        return None;
    }
    if bare.contains("non-reasoning")
        || bare.ends_with("-chat")
        || bare.ends_with("-chat-latest")
        || bare.contains("embedding")
        || bare.contains("tts")
        || bare.contains("whisper")
        || bare.contains("dall-e")
        || bare.contains("moderation")
        || bare.contains("rerank")
    {
        return Some(OfflineReasoningProfile::NonReasoning);
    }

    // Anthropic / Claude / Fable / Mythos
    if bare.starts_with("fable-5") || bare.starts_with("mythos-5") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "medium", "high", "xhigh", "max",
        ])));
    }
    if let Some((maj, min)) = parse_claude_version(&bare) {
        if maj >= 5 || (maj == 4 && min >= 7) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "xhigh", "max",
            ])));
        }
        if maj == 4 && min == 6 {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "max",
            ])));
        }
        if maj == 4 && min == 5 && bare.contains("opus") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high",
            ])));
        }
        if (maj == 3 && min >= 7) || (maj == 4 && min <= 5) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "max",
            ])));
        }
        return Some(OfflineReasoningProfile::NonReasoning);
    }

    // OpenAI GPT & o-series
    if bare.starts_with("gpt-4") || bare.starts_with("gpt-3.5") {
        return Some(OfflineReasoningProfile::NonReasoning);
    }
    if bare.starts_with("gpt-daybreak") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "none", "low", "medium", "high", "xhigh", "max",
        ])));
    }
    if let Some(rest) = bare.strip_prefix("gpt-") {
        let ver_token = rest.split(['-', '_']).next().unwrap_or_default();
        let (maj, min) = if let Some((maj_s, min_s)) = ver_token.split_once('.') {
            (
                maj_s.parse::<u32>().ok().unwrap_or(0),
                min_s
                    .split('.')
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0),
            )
        } else {
            (ver_token.parse::<u32>().ok().unwrap_or(0), 0)
        };
        if maj >= 6 || (maj == 5 && min >= 6) {
            if bare.contains("astra")
                || bare.starts_with("gpt-6.1-sol")
                || bare.starts_with("gpt-6.2")
            {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "low", "medium", "high", "xhigh", "max",
                ])));
            }
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "low", "medium", "high", "xhigh", "max",
            ])));
        }
        if maj == 5 {
            let is_pro = bare.split(['-', '_']).any(|s| s == "pro");
            let is_codex = bare.split(['-', '_']).any(|s| s == "codex");
            if is_pro {
                if min == 0 {
                    return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&["high"])));
                }
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "medium", "high", "xhigh",
                ])));
            }
            if min >= 2 {
                if min == 2 && is_codex {
                    return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                        "low", "medium", "high", "xhigh",
                    ])));
                }
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "none", "low", "medium", "high", "xhigh",
                ])));
            }
            if min == 1 {
                if is_codex {
                    if bare.contains("max") {
                        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                            "low", "medium", "high", "xhigh",
                        ])));
                    }
                    return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                        "low", "medium", "high",
                    ])));
                }
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "none", "low", "medium", "high",
                ])));
            }
            if is_codex {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "low", "medium", "high",
                ])));
            }
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "minimal", "low", "medium", "high",
            ])));
        }
    }
    if is_openai_o_series(&bare) {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "medium", "high",
        ])));
    }

    // Google Gemini
    if bare.starts_with("gemini-") {
        if is_gemini_4_xhigh_model(&bare) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "xhigh",
            ])));
        }
        if bare.starts_with("gemini-4") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high",
            ])));
        }
        if bare.starts_with("gemini-3") {
            let is_pro = bare.contains("pro");
            let is_late_flash = bare.starts_with("gemini-3.7") || bare.starts_with("gemini-3.8");
            if is_pro || is_late_flash {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "low", "medium", "high",
                ])));
            }
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "minimal", "low", "medium", "high",
            ])));
        }
        if bare.starts_with("gemini-2.5-pro") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "max",
            ])));
        }
        if bare.starts_with("gemini-2.5-flash") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "low", "medium", "high", "max",
            ])));
        }
        if bare.contains("thinking") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "max",
            ])));
        }
        return Some(OfflineReasoningProfile::NonReasoning);
    }

    // DeepSeek
    if bare.starts_with("deepseek-") {
        if bare.starts_with("deepseek-v4") || bare.starts_with("deepseek-flash") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "low", "high", "max",
            ])));
        }
        if bare.starts_with("deepseek-v3.2") || bare.starts_with("deepseek-v3-2") {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "high",
            ])));
        }
        if bare.starts_with("deepseek-r1") || bare.starts_with("deepseek-reasoner") {
            return Some(OfflineReasoningProfile::Reasoning(Vec::new()));
        }
        return Some(OfflineReasoningProfile::NonReasoning);
    }

    // Z.ai / GLM
    if let Some(rest) = bare.strip_prefix("glm-")
        && let Some((maj, min)) = parse_two_part_version(rest)
    {
        if maj > 5 || (maj == 5 && min >= 3) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "high", "max",
            ])));
        }
        if maj == 5 && min == 2 {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "high", "max",
            ])));
        }
        if (maj == 5 && min <= 1) || (maj == 4 && min >= 5) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "high",
            ])));
        }
        return Some(OfflineReasoningProfile::NonReasoning);
    }

    // MiniMax
    if let Some(rest) = bare.strip_prefix("minimax-m")
        && let Some((maj, min)) = parse_two_part_version(rest)
    {
        if maj >= 4 || (maj == 3 && min >= 1) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "xhigh", "max",
            ])));
        }
        if maj == 3 {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "high",
            ])));
        }
        if maj == 2 {
            return Some(OfflineReasoningProfile::Reasoning(Vec::new()));
        }
    }

    // Moonshot / Kimi
    if bare.starts_with("kimi-for-coding") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "none", "high",
        ])));
    }
    if let Some(rest) = bare.strip_prefix("kimi-k")
        && let Some((maj, min)) = parse_two_part_version(rest)
    {
        if maj > 3 || (maj == 3 && min >= 1) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "medium", "high", "max",
            ])));
        }
        if maj == 3 {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "low", "high", "max",
            ])));
        }
        if maj == 2 && (min == 5 || min == 6) {
            return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                "none", "high",
            ])));
        }
        if maj == 2 && (min >= 7 || bare.contains("thinking")) {
            return Some(OfflineReasoningProfile::Reasoning(Vec::new()));
        }
    }

    // Alibaba / Qwen
    if bare.starts_with("qwen4") || bare.starts_with("qwen-4") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "none", "low", "high", "xhigh",
        ])));
    }
    if bare.starts_with("qwen3.8") || bare.starts_with("qwen3-8") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "medium", "xhigh",
        ])));
    }
    if bare.starts_with("qwen3") || bare.starts_with("qwq") || bare.starts_with("qvq") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "none", "low", "medium", "high",
        ])));
    }

    // xAI / Grok
    if let Some(rest) = bare.strip_prefix("grok-") {
        if rest.starts_with("4.20") || rest.starts_with("4-20") {
            return Some(OfflineReasoningProfile::Reasoning(Vec::new()));
        }
        if let Some((maj, min)) = parse_two_part_version(rest) {
            if maj >= 5 || (maj == 4 && min >= 5) {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "low", "medium", "high", "xhigh",
                ])));
            }
            if maj == 4 && min == 3 {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "none", "low", "medium", "high", "xhigh",
                ])));
            }
            if maj == 3 && bare.contains("mini") {
                return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
                    "low", "high",
                ])));
            }
        }
    }

    // ByteDance / Doubao Seed
    if bare.starts_with("doubao-seed-1.8")
        || bare.starts_with("doubao-seed-1-8")
        || bare.starts_with("doubao-seed-2")
        || bare.starts_with("doubao-seed-code")
    {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "minimal", "low", "medium", "high",
        ])));
    }

    // StepFun
    if bare.starts_with("step-3.7") || bare.starts_with("step-3-7") || bare.starts_with("step-5") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "medium", "high",
        ])));
    }
    if bare.starts_with("step-3.5") || bare.starts_with("step-3-5") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "high",
        ])));
    }

    // Xiaomi / MiMo (levelless reasoning — rejects discrete effort params)
    if bare.starts_with("mimo-") {
        return Some(OfflineReasoningProfile::Reasoning(Vec::new()));
    }

    // Meta Muse family
    if bare.starts_with("muse-ember")
        || bare.starts_with("muse-wonder")
        || ((bare.starts_with("muse-spark-1.3") || bare.starts_with("muse-spark-1-3"))
            && !bare.contains("-contributor"))
    {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "minimal", "low", "medium", "high", "xhigh", "max",
        ])));
    }
    if bare.starts_with("muse-spark-1.1")
        || bare.starts_with("muse-spark-1-1")
        || bare.starts_with("muse-spark-1.2")
        || bare.starts_with("muse-spark-1-2")
        || ((bare.starts_with("muse-spark-1.3") || bare.starts_with("muse-spark-1-3"))
            && bare.contains("-contributor"))
    {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "minimal", "low", "medium", "high", "xhigh",
        ])));
    }
    if bare.starts_with("muse-spark-open") || bare.starts_with("muse-glimmer") {
        return Some(OfflineReasoningProfile::Reasoning(efforts_vec(&[
            "low", "medium", "high", "xhigh",
        ])));
    }

    None
}

/// Offline Tier 2 maker-aligned reasoning effort fallback.
///
/// Respects explicit `capabilities.reasoning == false`. For known reasoning models, returns the
/// maker-verified effort ladder even when upstream omitted `capabilities` (`None`); for fixed /
/// levelless reasoning models (e.g. `deepseek-r1`, `minimax-m2.7`, `mimo-v2.6-pro`), returns `[]`.
pub(crate) fn fallback_reasoning_efforts(
    model_id: &str,
    protocols: &[String],
    _preferred_api: Option<&str>,
    _supported_apis: &[String],
    capabilities: &Option<Value>,
) -> Vec<String> {
    if capabilities_disables_reasoning(capabilities) || is_pure_passthrough_protocols(protocols) {
        return Vec::new();
    }
    match offline_reasoning_profile(model_id) {
        Some(OfflineReasoningProfile::Reasoning(efforts)) => efforts,
        Some(OfflineReasoningProfile::NonReasoning) => Vec::new(),
        None => {
            if capabilities_has_reasoning(capabilities) {
                efforts_vec(&["low", "medium", "high"])
            } else {
                Vec::new()
            }
        }
    }
}
