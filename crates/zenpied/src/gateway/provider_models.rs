//! 供应商模型目录自动与手动刷新引擎（SWR 磁盘缓存、SingleFlight 去重、30m TTL 与仅增量路由同步）。
//!
//! Core Wasm 插件运行在 `wasm32-unknown-unknown` 沙箱中，没有系统时钟（core-wasm-abi.md §9），
//! 因此本模块在宿主侧统一承担：
//! 1. **磁盘 SWR 缓存**：持久化至 `~/.zenpie/cache/provider-models.json`，支持零阻塞首帧读取，
//!    文件损坏自动自愈；上游失败或离线时保留最近一次成功目录（`stale = true`），绝不清空可用模型。
//! 2. **定时自动刷新（30m TTL）**：后台按 5 分钟周期轮询「已配置 Key 且缓存缺失或过期」的活跃 `provider` 插件
//!    （首次轮询在启动满一个周期后执行），未配置凭据时零网络请求。
//! 3. **写接口保持上游零副作用**：网关的添加/轮换 KeyPool、OAuth `finish` 与插件启停/热更新写接口绝不隐式并发拉取上游，
//!    避免与紧随其后的 OAuth 换 token 或推理请求产生竞态；桌面端 GUI 在用户绑定凭据或完成登录后显式发起异步刷新。
//! 4. **手动强制刷新**：绕过 TTL 并发拉取单个或全部已配置供应商，单供应商超时（15s）与报错局部隔离。
//! 5. **仅增量路由同步（Option A）**：发现新模型时仅向 `router-core` 追加尚不存在的路由条目，
//!    绝不覆盖或删除用户自定义路由与别名。

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use zenpie_api::{
    ModelWebSearchCapability, PluginState, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse, RefreshProviderModelsRequest,
    UpdateProviderModelsSelectionRequest, paths,
};
use zenpie_core::config::{GatewayConfig, ModelSelectionMode, ProviderModelSelection};
use zenpie_host::bus::CallContext;

use super::admin::{AdminError, AdminResult};
use super::pipeline::redact_observer_text;
use super::{GatewayError, Shared, shutdown_signal};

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

fn bare_model_id(model_id: &str) -> String {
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

fn protocol_from_supported_api(raw: &str) -> Option<&'static str> {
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

fn is_pure_passthrough_protocols(protocols: &[String]) -> bool {
    let mut has_any = false;
    for p in protocols {
        let norm = super::protocol::normalize_protocol(p);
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

/// Reconcile `protocols` with `supported_apis` (passthrough-protocols-scope.md §4.1):
/// - If `supported_apis` recognizes >= 1 protocol and ALL belong to `PASSTHROUGH_PROTOCOLS`
///   (no `CHAT_PROTOCOLS`), replace `protocols` with ONLY those passthrough protocols (stripping
///   default `"openai"` / `"openai_chat"`).
/// - If `supported_apis` includes chat + passthrough (or chat only), keep existing `protocols`
///   (seeding from `fallback_protocols` or `["openai"]` when empty) and append any missing
///   normalized protocols (preserving `"responses"` -> `"openai_responses"` promotion).
fn reconcile_model_protocols(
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
            .any(|existing| super::protocol::normalize_protocol(existing) == dp)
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

fn is_openai_o_series(bare: &str) -> bool {
    let bytes = bare.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'o' || !bytes[1].is_ascii_digit() {
        return false;
    }
    bytes.len() == 2 || matches!(bytes[2], b'-' | b'.' | b'_')
}

fn efforts_vec(levels: &[&str]) -> Vec<String> {
    levels.iter().map(|s| (*s).to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OfflineReasoningProfile {
    /// Known reasoning model with its discrete effort ladder (empty = fixed/levelless reasoning).
    Reasoning(Vec<String>),
    /// Known non-reasoning model.
    NonReasoning,
}

/// Offline maker-aligned reasoning profile derived from models.dev v2 + OpenCode + Magpie.
/// Returns `None` for genuinely unknown/custom model IDs.
fn offline_reasoning_profile(model_id: &str) -> Option<OfflineReasoningProfile> {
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

/// TTL for the host-side `models.dev` catalog cache (6 hours).
const MODELS_DEV_TTL_SECS: u64 = 6 * 60 * 60;
/// Minimum interval between forced refreshes of `models.dev` once populated (5 minutes).
const MODELS_DEV_FORCE_MIN_INTERVAL_SECS: u64 = 5 * 60;
const MODELS_DEV_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const MODELS_DEV_CACHE_SCHEMA_VERSION: u32 = 1;
const MODELS_DEV_CACHE_FILENAME: &str = "models-dev-efforts.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ModelsDevReasoning {
    Effort { values: Vec<String> },
    ToggleOnly,
    BudgetOnly { toggle: bool },
    Levelless,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelsDevMatch {
    Reasoning { efforts: Vec<String> },
    Disabled,
}

impl ModelsDevReasoning {
    fn to_match(&self) -> ModelsDevMatch {
        match self {
            Self::Effort { values } => ModelsDevMatch::Reasoning {
                efforts: normalize_effort_list(values),
            },
            Self::ToggleOnly => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["none", "high"]),
            },
            Self::BudgetOnly { toggle: true } => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["none", "low", "medium", "high", "max"]),
            },
            Self::BudgetOnly { toggle: false } => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["low", "medium", "high", "max"]),
            },
            Self::Levelless => ModelsDevMatch::Reasoning {
                efforts: Vec::new(),
            },
            Self::Disabled => ModelsDevMatch::Disabled,
        }
    }

    fn is_inheritable_kin(&self) -> bool {
        matches!(
            self,
            Self::Effort { .. } | Self::ToggleOnly | Self::BudgetOnly { .. }
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ModelsDevCacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    fetched_at: u64,
    #[serde(default)]
    providers: BTreeMap<String, BTreeMap<String, ModelsDevReasoning>>,
}

/// Host-side compact cache of `https://models.dev/api.json` reasoning metadata.
///
/// Enriches every provider (`zenmux`, `provider-std`, `copilot`, `glm`, `minimax`, `opendesign`,
/// custom relays) without inflating Wasm plugins or adding new sandbox network permissions.
#[derive(Debug)]
struct ModelsDevCache {
    cache_path: PathBuf,
    data: Mutex<ModelsDevCacheFile>,
    flights: SingleFlight<()>,
}

fn parse_models_dev_catalog(raw: &Value) -> BTreeMap<String, BTreeMap<String, ModelsDevReasoning>> {
    let mut out = BTreeMap::new();
    let Some(root) = raw.as_object() else {
        return out;
    };
    for (prov_key, prov_val) in root {
        let Some(models_obj) = prov_val.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut prov_models = BTreeMap::new();
        for (model_key, model_val) in models_obj {
            let Some(reasoning) = model_val.get("reasoning").and_then(Value::as_bool) else {
                continue;
            };
            let entry = if !reasoning {
                ModelsDevReasoning::Disabled
            } else {
                let mut effort_values: Vec<String> = Vec::new();
                let mut has_toggle = false;
                let mut has_budget = false;
                if let Some(opts) = model_val.get("reasoning_options").and_then(Value::as_array) {
                    for opt in opts {
                        match opt.get("type").and_then(Value::as_str) {
                            Some("effort") => {
                                if let Some(vals) = opt.get("values").and_then(Value::as_array) {
                                    let raw_vals: Vec<String> = vals
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_string)
                                        .collect();
                                    let norm = normalize_effort_list(&raw_vals);
                                    if !norm.is_empty() {
                                        effort_values = norm;
                                    }
                                }
                            }
                            Some("toggle") => has_toggle = true,
                            Some("budget") => has_budget = true,
                            _ => {}
                        }
                    }
                }
                if !effort_values.is_empty() {
                    ModelsDevReasoning::Effort {
                        values: effort_values,
                    }
                } else if has_budget {
                    ModelsDevReasoning::BudgetOnly { toggle: has_toggle }
                } else if has_toggle {
                    ModelsDevReasoning::ToggleOnly
                } else {
                    ModelsDevReasoning::Levelless
                }
            };
            let key_lower = model_key.trim().to_ascii_lowercase();
            if !key_lower.is_empty() {
                prov_models.insert(key_lower.clone(), entry.clone());
            }
            if let Some(id_str) = model_val.get("id").and_then(Value::as_str) {
                let id_lower = id_str.trim().to_ascii_lowercase();
                if !id_lower.is_empty() && id_lower != key_lower {
                    prov_models.insert(id_lower, entry);
                }
            }
        }
        if !prov_models.is_empty() {
            out.insert(prov_key.trim().to_ascii_lowercase(), prov_models);
        }
    }
    out
}

fn normalize_maker_catalog(vendor: &str) -> Option<&'static str> {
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
    None
}

fn infer_maker_from_bare(bare: &str) -> Option<&'static str> {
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
    None
}

fn maker_catalog_keys(maker: &str) -> &'static [&'static str] {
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
        _ => &[],
    }
}

fn normalize_provider_catalog_key(provider_id: &str) -> Vec<String> {
    let lower = provider_id.trim().to_ascii_lowercase();
    let mut keys = Vec::new();
    if lower.is_empty() {
        return keys;
    }
    if lower == "copilot" || lower == "github-copilot" {
        keys.push("github-copilot".to_string());
    }
    if let Some(maker) = normalize_maker_catalog(&lower) {
        for &k in maker_catalog_keys(maker) {
            if !keys.iter().any(|existing| existing == k) {
                keys.push(k.to_string());
            }
        }
    }
    if !keys.iter().any(|existing| existing == &lower) {
        keys.push(lower);
    }
    keys
}

/// Swap dot <-> hyphen between adjacent ASCII digits (e.g. `4.7` <-> `4-7`).
fn swap_version_sep(s: &str, from: u8, to: u8) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = bytes.to_vec();
    let mut changed = false;
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
            changed = true;
        }
    }
    if changed {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn strip_trailing_model_tags(bare: &str) -> String {
    let mut s = bare.to_string();
    if let Some((head, _)) = s.split_once('@')
        && !head.is_empty()
    {
        s = head.to_string();
    }
    for suffix in [":free", ":exacto", ":nitro", ":floor", ":thinking", "-v1:0"] {
        if let Some(head) = s.strip_suffix(suffix)
            && !head.is_empty()
        {
            s = head.to_string();
        }
    }
    for suffix in ["-latest", "-preview", "-exp"] {
        if let Some(head) = s.strip_suffix(suffix)
            && !head.is_empty()
        {
            s = head.to_string();
        }
    }
    // Strip trailing `-YYYYMMDD` or `-YYYY-MM-DD` date stamp
    let bytes = s.as_bytes();
    if bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        s.truncate(bytes.len() - 9);
    } else if bytes.len() > 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        s.truncate(bytes.len() - 11);
    }
    s
}

fn bare_lookup_candidates(bare: &str) -> Vec<String> {
    let mut cands = Vec::new();
    let push_uniq = |list: &mut Vec<String>, val: String| {
        if !val.is_empty() && !list.iter().any(|x| x == &val) {
            list.push(val);
        }
    };
    push_uniq(&mut cands, bare.to_string());
    if let Some(v) = swap_version_sep(bare, b'.', b'-') {
        push_uniq(&mut cands, v);
    }
    if let Some(v) = swap_version_sep(bare, b'-', b'.') {
        push_uniq(&mut cands, v);
    }
    let stripped = strip_trailing_model_tags(bare);
    if stripped != bare {
        push_uniq(&mut cands, stripped.clone());
        if let Some(v) = swap_version_sep(&stripped, b'.', b'-') {
            push_uniq(&mut cands, v);
        }
        if let Some(v) = swap_version_sep(&stripped, b'-', b'.') {
            push_uniq(&mut cands, v);
        }
    }
    cands
}

/// Extract versionless family kin key + numeric version tuple for forward-compatible kin lookup.
/// Example: `"gpt-6.2-sol"` -> `("gpt-sol", vec![6, 2])`, `"claude-opus-4-7"` -> `("claude-opus", vec![4, 7])`.
fn versionless_kin_and_version(bare: &str) -> Option<(String, Vec<u32>)> {
    let cleaned = strip_trailing_model_tags(bare);
    let mut kin_parts: Vec<&str> = Vec::new();
    let mut version: Vec<u32> = Vec::new();
    for tok in cleaned.split(['-', '_', '.']).filter(|t| !t.is_empty()) {
        if tok.bytes().all(|b| b.is_ascii_digit()) {
            if tok.len() <= 3
                && let Ok(n) = tok.parse::<u32>()
            {
                version.push(n);
            }
        } else {
            kin_parts.push(tok);
        }
    }
    if kin_parts.is_empty() || version.is_empty() {
        return None;
    }
    Some((kin_parts.join("-"), version))
}

impl ModelsDevCache {
    fn open(cache_dir: &Path) -> Self {
        let cache_path = cache_dir.join(MODELS_DEV_CACHE_FILENAME);
        let data = std::fs::read(&cache_path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<ModelsDevCacheFile>(&raw).ok())
            .filter(|parsed| parsed.schema_version == MODELS_DEV_CACHE_SCHEMA_VERSION)
            .unwrap_or_default();
        Self {
            cache_path,
            data: Mutex::new(data),
            flights: SingleFlight::default(),
        }
    }

    fn lock_data(&self) -> std::sync::MutexGuard<'_, ModelsDevCacheFile> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn should_refresh(&self, now: u64, force: bool) -> bool {
        let guard = self.lock_data();
        if guard.providers.is_empty() || guard.fetched_at == 0 {
            return true;
        }
        let age = now.saturating_sub(guard.fetched_at);
        if force {
            age >= MODELS_DEV_FORCE_MIN_INTERVAL_SECS
        } else {
            age >= MODELS_DEV_TTL_SECS
        }
    }

    fn store_catalog(
        &self,
        providers: BTreeMap<String, BTreeMap<String, ModelsDevReasoning>>,
        now: u64,
    ) {
        if providers.is_empty() {
            return;
        }
        let file = ModelsDevCacheFile {
            schema_version: MODELS_DEV_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            providers,
        };
        {
            let mut guard = self.lock_data();
            *guard = file.clone();
        }
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }

    async fn refresh_if_stale(&self, client: &reqwest::Client, now: u64, force: bool) {
        if !self.should_refresh(now, force) {
            return;
        }
        let _ = self
            .flights
            .run("models_dev", async {
                let resp = client
                    .get(MODELS_DEV_URL)
                    .timeout(MODELS_DEV_FETCH_TIMEOUT)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("models.dev HTTP {}", resp.status()));
                }
                let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
                let raw: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let parsed = parse_models_dev_catalog(&raw);
                if parsed.is_empty() {
                    return Err("models.dev catalog empty".to_string());
                }
                self.store_catalog(parsed, now_secs());
                Ok(())
            })
            .await
            .inspect_err(|err| {
                tracing::debug!(error = %err, "models.dev reasoning catalog refresh skipped/failed");
            });
    }

    fn lookup(&self, provider_id: &str, model_id: &str) -> Option<ModelsDevMatch> {
        let guard = self.lock_data();
        if guard.providers.is_empty() {
            return None;
        }
        let full_lower = model_id.trim().to_ascii_lowercase();
        let bare = bare_model_id(model_id);
        if bare.is_empty() {
            return None;
        }
        let cands = bare_lookup_candidates(&bare);

        // Extract optional explicit vendor segment before the final `/` (e.g. `openrouter/anthropic/claude-opus-4.7` -> `anthropic`).
        let mut raw_clean = full_lower.as_str();
        if raw_clean.starts_with('[')
            && let Some(end) = raw_clean.find(']')
        {
            let tail = raw_clean[end + 1..].trim();
            if !tail.is_empty() {
                raw_clean = tail;
            }
        }
        let segments: Vec<&str> = raw_clean.split('/').filter(|s| !s.is_empty()).collect();
        let explicit_vendor = if segments.len() >= 2 {
            Some(segments[segments.len() - 2])
        } else {
            None
        };

        // Ordered canonical makers to inspect first (explicit vendor -> inferred from bare model ID -> provider_id maker).
        let mut makers: Vec<&'static str> = Vec::new();
        for m in [
            explicit_vendor.and_then(normalize_maker_catalog),
            infer_maker_from_bare(&bare),
            normalize_maker_catalog(provider_id),
        ]
        .into_iter()
        .flatten()
        {
            if !makers.contains(&m) {
                makers.push(m);
            }
        }

        // Priority 1: Maker catalog(s) — always wins over lagging aggregator catalogs like `zenmux`.
        for maker in &makers {
            for &cat_key in maker_catalog_keys(maker) {
                let Some(models) = guard.providers.get(cat_key) else {
                    continue;
                };
                for cand in &cands {
                    if let Some(found) = models.get(cand) {
                        return Some(found.to_match());
                    }
                    if let Some(ev) = explicit_vendor {
                        let qualified = format!("{ev}/{cand}");
                        if let Some(found) = models.get(&qualified) {
                            return Some(found.to_match());
                        }
                    }
                }
            }
        }

        // Priority 2: Provider-specific catalog (e.g. `zenmux`, `github-copilot`, `openrouter`).
        for prov_key in normalize_provider_catalog_key(provider_id) {
            let Some(models) = guard.providers.get(&prov_key) else {
                continue;
            };
            if let Some(found) = models.get(&full_lower) {
                return Some(found.to_match());
            }
            if let Some(ev) = explicit_vendor {
                for cand in &cands {
                    let qualified = format!("{ev}/{cand}");
                    if let Some(found) = models.get(&qualified) {
                        return Some(found.to_match());
                    }
                }
            }
            for cand in &cands {
                if let Some(found) = models.get(cand) {
                    return Some(found.to_match());
                }
            }
        }

        // Priority 3: Versionless kin inheritance inside maker catalog (only from version <= query version,
        // never for known non-reasoning models).
        if !matches!(
            offline_reasoning_profile(&bare),
            Some(OfflineReasoningProfile::NonReasoning)
        ) && let Some((want_kin, want_ver)) = versionless_kin_and_version(&bare)
        {
            let mut best: Option<(Vec<u32>, &ModelsDevReasoning)> = None;
            for maker in &makers {
                for &cat_key in maker_catalog_keys(maker) {
                    let Some(models) = guard.providers.get(cat_key) else {
                        continue;
                    };
                    for (k, entry) in models {
                        if !entry.is_inheritable_kin() {
                            continue;
                        }
                        let k_bare = bare_model_id(k);
                        let Some((cand_kin, cand_ver)) = versionless_kin_and_version(&k_bare)
                        else {
                            continue;
                        };
                        if cand_kin != want_kin || cand_ver > want_ver {
                            continue;
                        }
                        if best
                            .as_ref()
                            .is_none_or(|(best_ver, _)| cand_ver > *best_ver)
                        {
                            best = Some((cand_ver, entry));
                        }
                    }
                }
            }
            if let Some((_, entry)) = best {
                return Some(entry.to_match());
            }
        }

        None
    }
}

fn ensure_capabilities_reasoning(capabilities: &mut Option<Value>, enabled: bool) {
    match capabilities {
        Some(Value::Object(map)) => {
            map.insert("reasoning".to_string(), Value::Bool(enabled));
        }
        None if enabled => {
            *capabilities = Some(json!({"reasoning": true}));
        }
        _ => {}
    }
}

#[cfg(test)]
fn ensure_item_reasoning_efforts(item: &mut ProviderModelItem, fallback_protocols: &[String]) {
    enrich_item_reasoning(item, "", "", fallback_protocols, None);
}

fn enrich_item_reasoning(
    item: &mut ProviderModelItem,
    plugin_id: &str,
    provider_id: &str,
    fallback_protocols: &[String],
    models_dev: Option<&ModelsDevCache>,
) {
    reconcile_model_protocols(
        &mut item.protocols,
        &item.supported_apis,
        fallback_protocols,
    );
    let protos = if item.protocols.is_empty() {
        fallback_protocols
    } else {
        &item.protocols
    };
    if is_pure_passthrough_protocols(protos) {
        item.reasoning_efforts.clear();
        item.default_reasoning_effort = None;
        return;
    }

    let is_zenmux = plugin_id == "provider-zenmux" || provider_id.eq_ignore_ascii_case("zenmux");
    let allow_models_dev_override =
        is_zenmux || matches!(plugin_id, "provider-std" | "provider-minimax");
    let existing = normalize_effort_list(&item.reasoning_efforts);

    // 1. Live `models.dev` enrichment (universal across all providers; overrides static fallbacks
    //    on built-in catalog providers `provider-zenmux` / `provider-std` / `provider-minimax`).
    if let Some(md_match) = models_dev.and_then(|cache| cache.lookup(provider_id, &item.id)) {
        match md_match {
            ModelsDevMatch::Reasoning { efforts } => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                if existing.is_empty() || allow_models_dev_override {
                    item.reasoning_efforts = efforts;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            ModelsDevMatch::Disabled => {
                if allow_models_dev_override
                    || capabilities_disables_reasoning(&item.capabilities)
                    || existing.is_empty()
                {
                    item.reasoning_efforts.clear();
                    item.default_reasoning_effort = None;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
        }
        if item.reasoning_efforts.is_empty() {
            item.default_reasoning_effort = None;
        }
        return;
    }

    // 2. Offline maker-aligned matrix + explicit capabilities guard.
    if capabilities_disables_reasoning(&item.capabilities) {
        if is_zenmux
            && let Some(OfflineReasoningProfile::Reasoning(efforts)) =
                offline_reasoning_profile(&item.id)
        {
            ensure_capabilities_reasoning(&mut item.capabilities, true);
            item.reasoning_efforts = efforts;
            if item.reasoning_efforts.is_empty() {
                item.default_reasoning_effort = None;
            }
            return;
        }
        item.reasoning_efforts.clear();
        item.default_reasoning_effort = None;
        return;
    }

    if existing.is_empty() || is_zenmux {
        match offline_reasoning_profile(&item.id) {
            Some(OfflineReasoningProfile::Reasoning(efforts)) => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                item.reasoning_efforts = efforts;
            }
            Some(OfflineReasoningProfile::NonReasoning) => {
                item.reasoning_efforts.clear();
                item.default_reasoning_effort = None;
            }
            None => {
                if existing.is_empty() {
                    if capabilities_has_reasoning(&item.capabilities) {
                        item.reasoning_efforts = efforts_vec(&["low", "medium", "high"]);
                    } else {
                        item.reasoning_efforts.clear();
                    }
                } else {
                    item.reasoning_efforts = existing;
                }
            }
        }
    } else {
        item.reasoning_efforts = existing;
    }

    if item.reasoning_efforts.is_empty() {
        item.default_reasoning_effort = None;
    }
}

/// 模型目录缓存的 Fresh TTL（30 分钟）。
pub(crate) const PROVIDER_MODELS_TTL_SECS: u64 = 30 * 60;
/// 后台自动刷新检查周期（5 分钟扫描一次，首次扫描在启动满一个周期后执行，只对过期且已绑 Key 的供应商发请求）。
pub(crate) const AUTO_REFRESH_POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// 单个插件 `provider.list-providers` 超时预算。
const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 单个供应商 `provider.models` 超时预算（单供应商隔离，避免慢上游拖垮全局刷新）。
const PROVIDER_MODELS_BUDGET: Duration = Duration::from_secs(15);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_FILENAME: &str = "provider-models.json";
const ROUTER_CORE_ID: &str = "router-core";

/// 手动或自动刷新的筛选与行为参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefreshFilter {
    /// 限定只刷新某个插件；为空时覆盖全部活跃 `provider` 插件。
    pub(crate) plugin_id: Option<String>,
    /// 限定只刷新某个 provider；为空时覆盖匹配插件下的全部已配置 provider。
    pub(crate) provider_id: Option<String>,
    /// 是否将新发现模型增量同步到 `router-core` 路由（仅追加缺失项，默认 `true`）。
    pub(crate) sync_routes: bool,
    /// 为 `true` 时绕过 Fresh TTL 强制向上游拉取；自动刷新设为 `false`。
    pub(crate) force: bool,
}

impl Default for RefreshFilter {
    fn default() -> Self {
        Self {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
            force: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    entries: Vec<ProviderModelsEntry>,
}

/// 同键并发去重器（复用 `zenpie-host` 同款 `watch::channel` 模式）。
type FlightVal<T> = Option<Result<T, String>>;
type FlightsMap<T> = Mutex<BTreeMap<String, watch::Receiver<FlightVal<T>>>>;

#[derive(Debug)]
struct SingleFlight<T>(FlightsMap<T>);

impl<T> Default for SingleFlight<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

struct FlightLeader<'a, T> {
    flights: &'a FlightsMap<T>,
    key: String,
    tx: watch::Sender<FlightVal<T>>,
}

impl<T> Drop for FlightLeader<'_, T> {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx
                .send_replace(Some(Err("模型刷新任务已取消".to_string())));
        }
        self.flights
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl<T: Clone> SingleFlight<T> {
    async fn run(
        &self,
        key: &str,
        fetch: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        let (leader, mut rx) = {
            let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = map.get(key) {
                (None, existing.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(key.to_string(), rx.clone());
                (
                    Some(FlightLeader {
                        flights: &self.0,
                        key: key.to_string(),
                        tx,
                    }),
                    rx,
                )
            }
        };
        if let Some(leader) = leader {
            let out = fetch.await;
            leader.tx.send_replace(Some(out.clone()));
            return out;
        }
        rx.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|v| v.clone())
            .unwrap_or_else(|| Err("模型刷新任务已取消".to_string()))
    }
}

/// 网关级供应商模型目录缓存与去重管理器。
#[derive(Debug)]
pub(crate) struct ProviderModelsStore {
    cache_path: PathBuf,
    ttl_secs: u64,
    entries: Mutex<BTreeMap<(String, String), ProviderModelsEntry>>,
    flights: SingleFlight<ProviderModelsEntry>,
    models_dev: Arc<ModelsDevCache>,
}

/// 记录单次模型目录拉取结果时的供应商元信息。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderMeta<'a> {
    pub(crate) plugin_id: &'a str,
    pub(crate) provider_id: &'a str,
    pub(crate) label: &'a str,
    pub(crate) pool: &'a str,
    pub(crate) protocols: &'a [String],
}

impl ProviderModelsStore {
    /// 从 `<cache_dir>/provider-models.json` 加载已有缓存；缺失或损坏时平滑回退为空缓存。
    pub(crate) fn open(cache_dir: &Path) -> Self {
        Self::open_with_ttl(cache_dir, PROVIDER_MODELS_TTL_SECS)
    }

    /// 指定 Fresh TTL 打开缓存（便于测试短 TTL）。
    pub(crate) fn open_with_ttl(cache_dir: &Path, ttl_secs: u64) -> Self {
        let cache_path = cache_dir.join(CACHE_FILENAME);
        let mut entries = BTreeMap::new();
        if let Ok(raw) = std::fs::read(&cache_path)
            && let Ok(parsed) = serde_json::from_slice::<CacheFile>(&raw)
            && parsed.schema_version == CACHE_SCHEMA_VERSION
        {
            for entry in parsed.entries {
                if !entry.plugin_id.is_empty() && !entry.provider_id.is_empty() {
                    entries.insert((entry.plugin_id.clone(), entry.provider_id.clone()), entry);
                }
            }
        }
        Self {
            cache_path,
            ttl_secs,
            entries: Mutex::new(entries),
            flights: SingleFlight::default(),
            models_dev: Arc::new(ModelsDevCache::open(cache_dir)),
        }
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), ProviderModelsEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 零阻塞读取当前磁盘/内存缓存快照，实时计算 `stale` 标记，并应用 Tier 2 推理档位兜底。
    pub(crate) fn snapshot(&self, now: u64) -> ProviderModelsResponse {
        let entries = self.lock_entries();
        let mut updated_at = 0u64;
        let providers: Vec<ProviderModelsEntry> = entries
            .values()
            .cloned()
            .map(|mut e| {
                updated_at = updated_at.max(e.fetched_at);
                e.stale = e.status == ProviderModelFetchStatus::Error
                    || e.fetched_at == 0
                    || now.saturating_sub(e.fetched_at) >= self.ttl_secs;
                let entry_plugin_id = e.plugin_id.clone();
                let entry_provider_id = e.provider_id.clone();
                let entry_protocols = e.protocols.clone();
                for m in &mut e.models {
                    enrich_item_reasoning(
                        m,
                        &entry_plugin_id,
                        &entry_provider_id,
                        &entry_protocols,
                        Some(&self.models_dev),
                    );
                }
                e.enabled_count = e.models.iter().filter(|m| m.enabled).count();
                e
            })
            .collect();
        ProviderModelsResponse {
            ttl_secs: self.ttl_secs,
            updated_at,
            providers,
            routes_added: Vec::new(),
        }
    }

    /// 零阻塞读取缓存快照，同时剔除已激活 provider 插件中未配置 KeyPool 的陈旧缓存条目，
    /// 并叠加 `GatewayConfig::model_visibility` 计算每条模型的 `enabled`、`selection_mode` 与 `enabled_count`。
    pub(crate) fn snapshot_for_active_plugins(
        &self,
        now: u64,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
    ) -> ProviderModelsResponse {
        let mut resp = self.snapshot(now);
        apply_visibility_and_configured_state(&mut resp, cfg, active_plugins);
        resp
    }

    /// 按 `provider_id` 反查所属 `plugin_id`（用于兼容缺省 `plugin` 字段的旧路由候选）。
    pub(crate) fn resolve_plugin_for_provider(&self, provider_id: &str) -> Option<String> {
        let trimmed = provider_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let entries = self.lock_entries();
        entries
            .values()
            .find(|e| e.provider_id == trimmed)
            .map(|e| e.plugin_id.clone())
    }

    /// 按 `(plugin_id, provider_id, model_id)` 查找模型元数据及所属供应商展示名。
    pub(crate) fn find_model(
        &self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
    ) -> Option<(String, ProviderModelItem)> {
        let entries = self.lock_entries();
        let entry = entries
            .get(&(plugin_id.to_string(), provider_id.to_string()))
            .or_else(|| {
                entries.values().find(|e| {
                    e.provider_id == provider_id
                        && (plugin_id.is_empty() || e.plugin_id == plugin_id)
                })
            })?;
        let mut item = entry.models.iter().find(|m| m.id == model_id)?.clone();
        enrich_item_reasoning(
            &mut item,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.protocols,
            Some(&self.models_dev),
        );
        let label = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        Some((label, item))
    }

    /// 解析 provider-qualified 模型标识（`{provider_id}/{model_id}` 或 `{plugin_id}/{provider_id}/{model_id}`），
    /// 仅匹配当前已启用的供应商模型。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn find_by_provider_qualified(
        &self,
        cfg: &GatewayConfig,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
        self.find_by_provider_qualified_for_active_plugins(cfg, &BTreeSet::new(), requested)
    }

    /// 解析 provider-qualified 模型标识，同时拒绝未配置 KeyPool 的活跃 provider 插件条目。
    pub(crate) fn find_by_provider_qualified_for_active_plugins(
        &self,
        cfg: &GatewayConfig,
        active_plugins: &BTreeSet<String>,
        requested: &str,
    ) -> Option<(ProviderModelsEntry, ProviderModelItem)> {
        let (first, rest) = requested.trim().split_once('/')?;
        if first.is_empty() || rest.is_empty() {
            return None;
        }
        let entries = self.lock_entries();
        let is_entry_active = |entry: &ProviderModelsEntry| -> bool {
            entry.status == ProviderModelFetchStatus::Ok
                && !(active_plugins.contains(&entry.plugin_id)
                    && !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry)))
        };
        // 1. Primary unambiguous match: `{provider_id}/{model_id}` (works even when `model_id` contains `/`)
        for entry in entries.values() {
            if !is_entry_active(entry) {
                continue;
            }
            if (entry.provider_id == first || entry.pool == first)
                && let Some(model) = entry.models.iter().find(|m| m.id == rest)
                && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
            {
                let mut m = model.clone();
                enrich_item_reasoning(
                    &mut m,
                    &entry.plugin_id,
                    &entry.provider_id,
                    &entry.protocols,
                    Some(&self.models_dev),
                );
                return Some((entry.clone(), m));
            }
        }
        // 2. Secondary explicit match: `{plugin_id}/{provider_id}/{model_id}`
        if let Some((provider_id, model_id)) = rest.split_once('/')
            && !provider_id.is_empty()
            && !model_id.is_empty()
            && let Some(entry) = entries.get(&(first.to_string(), provider_id.to_string()))
            && is_entry_active(entry)
            && let Some(model) = entry.models.iter().find(|m| m.id == model_id)
            && cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &model.id)
        {
            let mut m = model.clone();
            enrich_item_reasoning(
                &mut m,
                &entry.plugin_id,
                &entry.provider_id,
                &entry.protocols,
                Some(&self.models_dev),
            );
            return Some((entry.clone(), m));
        }
        None
    }

    /// 判断某供应商条目是否已缺失或超过 Fresh TTL。
    pub(crate) fn is_stale(&self, plugin_id: &str, provider_id: &str, now: u64) -> bool {
        let entries = self.lock_entries();
        let Some(entry) = entries.get(&(plugin_id.to_string(), provider_id.to_string())) else {
            return true;
        };
        entry.fetched_at == 0
            || now.saturating_sub(entry.fetched_at) >= self.ttl_secs
            || entry.status == ProviderModelFetchStatus::Error
    }

    /// 清理已卸载或已停用插件的陈旧缓存条目。
    pub(crate) fn retain_plugins(&self, active_plugins: &BTreeSet<String>) {
        let changed = {
            let mut entries = self.lock_entries();
            let before = entries.len();
            entries.retain(|(plugin_id, _), _| active_plugins.contains(plugin_id));
            entries.len() != before
        };
        if changed {
            self.persist(now_secs());
        }
    }

    /// 移除指定 `(plugin_id, provider_id)` 的陈旧缓存条目（例如该供应商已清空 KeyPool）。
    pub(crate) fn remove_entry(&self, plugin_id: &str, provider_id: &str) -> bool {
        let changed = {
            let mut entries = self.lock_entries();
            entries
                .remove(&(plugin_id.to_string(), provider_id.to_string()))
                .is_some()
        };
        if changed {
            self.persist(now_secs());
        }
        changed
    }

    /// 移除绑定指定 `(plugin_id, pool)` 的全部缓存条目（KeyPool 清空时调用，避免未配置供应商残留模型）。
    pub(crate) fn remove_pool(&self, plugin_id: &str, pool: &str) -> usize {
        let removed = {
            let mut entries = self.lock_entries();
            let before = entries.len();
            entries.retain(|_, entry| {
                !(entry.plugin_id == plugin_id
                    && (effective_entry_pool(entry) == pool || entry.provider_id == pool))
            });
            before.saturating_sub(entries.len())
        };
        if removed > 0 {
            self.persist(now_secs());
        }
        removed
    }

    /// 写入一次拉取结果（失败时保留最近一次成功目录，计算 `added`/`removed` 差异并原子落盘）。
    ///
    /// 返回 `(最新条目, 模型集合是否发生变化)`。
    pub(crate) fn record_result(
        &self,
        meta: ProviderMeta<'_>,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
        latency_ms: u64,
        now: u64,
    ) -> (ProviderModelsEntry, bool) {
        let key = (meta.plugin_id.to_string(), meta.provider_id.to_string());
        let (entry, changed) = {
            let mut entries = self.lock_entries();
            let prev = entries.get(&key).cloned();
            let (entry, changed) = match outcome {
                Ok(models) => {
                    let (added, removed) = prev
                        .as_ref()
                        .map(|p| diff_model_ids(&p.models, &models))
                        .unwrap_or_else(|| {
                            (models.iter().map(|m| m.id.clone()).collect(), Vec::new())
                        });
                    let changed = !added.is_empty()
                        || !removed.is_empty()
                        || prev
                            .as_ref()
                            .is_none_or(|p| p.status != ProviderModelFetchStatus::Ok);
                    let enabled_count = models.iter().filter(|m| m.enabled).count();
                    (
                        ProviderModelsEntry {
                            plugin_id: meta.plugin_id.to_string(),
                            provider_id: meta.provider_id.to_string(),
                            label: meta.label.to_string(),
                            pool: meta.pool.to_string(),
                            protocols: meta.protocols.to_vec(),
                            status: ProviderModelFetchStatus::Ok,
                            models,
                            fetched_at: now,
                            stale: false,
                            error: None,
                            latency_ms,
                            added,
                            removed,
                            selection_mode: "all".into(),
                            enabled_count,
                        },
                        changed,
                    )
                }
                Err((status, message)) => {
                    let preserved_models =
                        prev.as_ref().map(|p| p.models.clone()).unwrap_or_default();
                    let preserved_at = prev.as_ref().map_or(0, |p| p.fetched_at);
                    let enabled_count = preserved_models.iter().filter(|m| m.enabled).count();
                    (
                        ProviderModelsEntry {
                            plugin_id: meta.plugin_id.to_string(),
                            provider_id: meta.provider_id.to_string(),
                            label: meta.label.to_string(),
                            pool: meta.pool.to_string(),
                            protocols: meta.protocols.to_vec(),
                            status,
                            models: preserved_models,
                            fetched_at: preserved_at,
                            stale: true,
                            error: Some(message),
                            latency_ms,
                            added: Vec::new(),
                            removed: Vec::new(),
                            selection_mode: prev
                                .as_ref()
                                .map(|p| p.selection_mode.clone())
                                .unwrap_or_else(|| "all".into()),
                            enabled_count,
                        },
                        false,
                    )
                }
            };
            entries.insert(key, entry.clone());
            (entry, changed)
        };
        self.persist(now);
        (entry, changed)
    }

    fn persist(&self, now: u64) {
        let snapshot = {
            let entries = self.lock_entries();
            CacheFile {
                schema_version: CACHE_SCHEMA_VERSION,
                updated_at: now,
                entries: entries.values().cloned().collect(),
            }
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn diff_model_ids(
    prev: &[ProviderModelItem],
    next: &[ProviderModelItem],
) -> (Vec<String>, Vec<String>) {
    let prev_set: BTreeSet<&str> = prev.iter().map(|m| m.id.as_str()).collect();
    let next_set: BTreeSet<&str> = next.iter().map(|m| m.id.as_str()).collect();
    let added = next
        .iter()
        .filter(|m| !prev_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    let removed = prev
        .iter()
        .filter(|m| !next_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    (added, removed)
}

#[derive(Debug, Clone)]
struct ProviderDesc {
    id: String,
    name: String,
    pool: String,
    protocols: Vec<String>,
}

fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDesc> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let name = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let pool = item
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let mut protocols: Vec<String> = item
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|p| p.trim().to_ascii_lowercase())
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if protocols.is_empty() {
                protocols.push("openai".into());
            }
            Some(ProviderDesc {
                id,
                name,
                pool,
                protocols,
            })
        })
        .collect()
}

/// 将 `provider.models` 返回的任意插件模型数组归一化为统一结构（兼容全部官方与社区插件）。
pub(crate) fn normalize_provider_models(
    raw: &Value,
    default_protocols: &[String],
) -> Vec<ProviderModelItem> {
    let Some(items) = raw
        .as_array()
        .or_else(|| raw.get("data").and_then(Value::as_array))
        .or_else(|| raw.get("models").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && seen.insert(id.to_string())
            {
                out.push(ProviderModelItem {
                    id: id.to_string(),
                    name: id.to_string(),
                    protocols: if default_protocols.is_empty() {
                        vec!["openai".into()]
                    } else {
                        default_protocols.to_vec()
                    },
                    ..ProviderModelItem::default()
                });
            }
            continue;
        };
        let Some(id) = obj
            .get("id")
            .or_else(|| obj.get("baseModelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = obj
            .get("name")
            .or_else(|| obj.get("display_name"))
            .or_else(|| obj.get("displayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let owned_by = obj
            .get("owned_by")
            .or_else(|| obj.get("vendor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut protocols: Vec<String> = obj
            .get("protocols")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if protocols.is_empty() {
            protocols = if default_protocols.is_empty() {
                vec!["openai".into()]
            } else {
                default_protocols.to_vec()
            };
        }
        let limit = obj.get("limit").and_then(Value::as_object).and_then(|l| {
            let context = l.get("context").and_then(Value::as_u64);
            let output = l.get("output").and_then(Value::as_u64);
            (context.is_some() || output.is_some())
                .then_some(ProviderModelLimit { context, output })
        });
        let mut capabilities = obj.get("capabilities").cloned();
        let preferred_api = obj
            .get("preferred_api")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let supported_apis: Vec<String> = obj
            .get("supported_apis")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        reconcile_model_protocols(&mut protocols, &supported_apis, default_protocols);
        let (reasoning_efforts, default_reasoning_effort) =
            if capabilities_disables_reasoning(&capabilities)
                || is_pure_passthrough_protocols(&protocols)
            {
                (Vec::new(), None)
            } else {
                // Tier 1: plugin-reported reasoning_efforts (obj["reasoning_efforts"] / obj["efforts"] / capabilities.reasoning_efforts)
                let raw_efforts: Vec<String> = obj
                    .get("reasoning_efforts")
                    .or_else(|| obj.get("efforts"))
                    .or_else(|| {
                        obj.get("capabilities")
                            .and_then(|c| c.get("reasoning_efforts"))
                    })
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut reasoning_efforts = normalize_effort_list(&raw_efforts);
                // Tier 2: maker-aligned offline matrix when plugin omitted reasoning_efforts
                // (also enriches capabilities.reasoning for known reasoning models lacking capabilities)
                if reasoning_efforts.is_empty() {
                    if let Some(OfflineReasoningProfile::Reasoning(efforts)) =
                        offline_reasoning_profile(id)
                    {
                        ensure_capabilities_reasoning(&mut capabilities, true);
                        reasoning_efforts = efforts;
                    } else {
                        reasoning_efforts = fallback_reasoning_efforts(
                            id,
                            &protocols,
                            preferred_api.as_deref(),
                            &supported_apis,
                            &capabilities,
                        );
                    }
                }
                let default_reasoning_effort = if reasoning_efforts.is_empty() {
                    None
                } else {
                    obj.get("default_reasoning_effort")
                        .or_else(|| obj.get("default_effort"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty() && s != "default" && is_canonical_effort(s))
                };
                (reasoning_efforts, default_reasoning_effort)
            };
        let web_search = if is_pure_passthrough_protocols(&protocols) {
            None
        } else {
            parse_model_web_search_capability(obj.get("web_search"))
        };
        out.push(ProviderModelItem {
            id: id.to_string(),
            name,
            owned_by,
            protocols,
            limit,
            capabilities,
            preferred_api,
            supported_apis,
            enabled: true,
            reasoning_efforts,
            default_reasoning_effort,
            web_search,
        });
    }
    out
}

fn normalize_web_search_protocol(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "anthropic" | "messages" | "claude" => "anthropic".to_string(),
        "openai_responses" | "openai-responses" | "responses" => "openai_responses".to_string(),
        "openai_chat" | "openai-chat" | "chat.completions" | "chat_completions" | "openai" => {
            "openai_chat".to_string()
        }
        "gemini" | "google" | "vertex" => "gemini".to_string(),
        _ => zenpie_core::router::normalize_protocol(&trimmed),
    }
}

fn parse_model_web_search_capability(raw: Option<&Value>) -> Option<ModelWebSearchCapability> {
    let obj = raw?.as_object()?;
    let mut protocols = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = normalize_web_search_protocol(s);
                if !norm.is_empty() && !protocols.contains(&norm) {
                    protocols.push(norm);
                }
            }
        }
    }
    protocols.sort();
    let with_function_tools = obj
        .get("with_function_tools")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| protocols.iter().any(|p| p != "gemini"));
    let mut quirks = Vec::new();
    if let Some(arr) = obj.get("quirks").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let q = s.to_ascii_lowercase();
                if !quirks.contains(&q) {
                    quirks.push(q);
                }
            }
        }
    }
    quirks.sort();
    Some(ModelWebSearchCapability {
        protocols,
        with_function_tools,
        quirks,
    })
}

fn unwrap_plugin_result(raw: Value) -> Result<Value, (Option<String>, String)> {
    if let Some(ok) = raw.get("ok") {
        return Ok(ok.clone());
    }
    if let Some(err) = raw.get("err") {
        let code = err.get("code").and_then(Value::as_str).map(str::to_string);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("插件返回错误")
            .to_string();
        return Err((code, msg));
    }
    Ok(raw)
}

fn classify_models_error(code: Option<&str>, message: &str) -> ProviderModelFetchStatus {
    match code {
        Some("unsupported") => ProviderModelFetchStatus::Unsupported,
        Some("invalid-input" | "not-found")
            if message.contains("KeyPool")
                || message.contains("尚未配置")
                || message.contains("未配置")
                || message.contains("为空") =>
        {
            ProviderModelFetchStatus::Unconfigured
        }
        _ => ProviderModelFetchStatus::Error,
    }
}

/// Option A 仅增量路由同步（纯函数）：
/// 仅把尚未存在于 `routes[].name` 且未与 `aliases` 冲突的新模型追加到 `router-core` 的 `routes` 数组，
/// 绝不修改或删除任何既有路由与用户自定义别名。返回本次新增的路由 ID 列表。
pub(crate) fn merge_discovered_models_into_router_settings(
    router_settings: &mut Value,
    plugin_id: &str,
    provider_id: &str,
    pool: &str,
    default_protocols: &[String],
    models: &[ProviderModelItem],
) -> Vec<String> {
    if models.is_empty() {
        return Vec::new();
    }
    if !router_settings.is_object() {
        *router_settings = Value::Object(Map::new());
    }
    let Some(obj) = router_settings.as_object_mut() else {
        return Vec::new();
    };
    let mut existing: BTreeSet<String> = BTreeSet::new();
    if let Some(routes) = obj.get("routes").and_then(Value::as_array) {
        for r in routes {
            if let Some(name) = r.get("name").and_then(Value::as_str) {
                existing.insert(name.to_string());
            }
        }
    }
    if let Some(aliases) = obj.get("aliases").and_then(Value::as_object) {
        for alias in aliases.keys() {
            existing.insert(alias.clone());
        }
    }
    let mut added = Vec::new();
    let mut new_routes = Vec::new();
    for m in models {
        if !m.enabled || m.id.trim().is_empty() || !existing.insert(m.id.clone()) {
            continue;
        }
        let mut protocols = if !m.protocols.is_empty() {
            m.protocols.clone()
        } else if !default_protocols.is_empty() {
            default_protocols.to_vec()
        } else {
            vec!["openai".into()]
        };
        reconcile_model_protocols(&mut protocols, &m.supported_apis, default_protocols);
        added.push(m.id.clone());
        new_routes.push(json!({
            "name": m.id,
            "strategy": "failover",
            "auto_discovered": true,
            "candidates": [{
                "target": "provider",
                "plugin": plugin_id,
                "provider": provider_id,
                "pool": pool,
                "model": m.id,
                "protocols": protocols,
            }],
        }));
    }
    if new_routes.is_empty() {
        return Vec::new();
    }
    let routes_entry = obj
        .entry("routes".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !routes_entry.is_array() {
        *routes_entry = Value::Array(Vec::new());
    }
    if let Some(arr) = routes_entry.as_array_mut() {
        arr.extend(new_routes);
    }
    added
}

fn router_settings_view(cfg: &zenpie_core::config::GatewayConfig) -> Value {
    let mut base = match cfg.settings(ROUTER_CORE_ID, "default") {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if !cfg.router.is_empty()
        && let Value::Object(router_obj) = cfg.router.to_legacy_value()
    {
        for (k, v) in router_obj {
            base.insert(k, v);
        }
    }
    Value::Object(base)
}

pub(crate) fn effective_entry_pool(entry: &ProviderModelsEntry) -> &str {
    let pool = entry.pool.trim();
    if pool.is_empty() {
        entry.provider_id.as_str()
    } else {
        pool
    }
}

pub(crate) fn active_provider_plugins(s: &Shared) -> BTreeSet<String> {
    s.plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| info.id)
        .collect()
}

fn apply_visibility_and_configured_state(
    resp: &mut ProviderModelsResponse,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
) {
    resp.providers.retain_mut(|entry| {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            entry.models.clear();
            entry.enabled_count = 0;
            return true;
        }
        if active_plugins.contains(&entry.plugin_id)
            && !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry))
        {
            return false;
        }
        let sel = cfg.model_selection(&entry.plugin_id, &entry.provider_id);
        entry.selection_mode = sel.mode.as_str().to_string();
        for m in &mut entry.models {
            m.enabled = sel.is_model_enabled(&m.id);
        }
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
        true
    });
}

/// Remove stale `auto_discovered == true` route candidates/entries whose provider model is now
/// disabled in `GatewayConfig::model_visibility` or whose active provider plugin has no configured
/// keys. Never touches user-created routes!
pub(crate) fn prune_disabled_auto_discovered_routes_for_plugins(
    router_settings: &mut Value,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
) -> usize {
    let Some(routes) = router_settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            return true;
        }
        let route_name = route
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        cands.retain(|c| {
            let is_peer = c.get("target").and_then(Value::as_str) == Some("peer")
                || c.get("plugin").and_then(Value::as_str) == Some("peer");
            if is_peer {
                return true;
            }
            let plugin = c.get("plugin").and_then(Value::as_str).unwrap_or_default();
            let provider = c
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pool = c
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            let model = c
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&route_name);
            if plugin.is_empty() || provider.is_empty() {
                return true;
            }
            if active_plugins.contains(plugin) && !has_configured_key(cfg, plugin, pool) {
                return false;
            }
            cfg.is_model_enabled(plugin, provider, model)
        });
        if cands.is_empty() {
            removed += 1;
            false
        } else {
            true
        }
    });
    removed
}

/// 当某个供应商 KeyPool 清空最后一把密钥时，立即清理仅由自动发现生成的该池路由候选（不触碰用户手建路由）。
pub(crate) fn prune_unconfigured_pool_routes(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    pool_id: &str,
) -> usize {
    let mut settings = router_settings_view(cfg);
    let Some(routes) = settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            return true;
        }
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before_cands = cands.len();
        cands.retain(|c| {
            let plugin = c.get("plugin").and_then(Value::as_str).unwrap_or_default();
            let provider = c
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pool = c
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            !(plugin == plugin_id && (pool == pool_id || provider == pool_id))
        });
        if cands.is_empty() {
            removed += 1;
            false
        } else {
            if cands.len() != before_cands {
                removed += 1;
            }
            true
        }
    });
    if removed > 0 {
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
        cfg.plugin_settings
            .entry(ROUTER_CORE_ID.to_string())
            .or_default()
            .insert("default".to_string(), settings);
    }
    removed
}

#[cfg_attr(not(test), allow(dead_code))]
fn sync_routes_with_config(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
) -> (Vec<String>, usize) {
    sync_routes_with_config_for_plugins(cfg, entries, &BTreeSet::new())
}

fn normalized_unique_protocols(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let norm = super::protocol::normalize_protocol(item);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn candidate_effective_normalized_protocols(cand: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = cand.get("protocols").and_then(Value::as_array) {
        for v in arr.iter().filter_map(Value::as_str) {
            let norm = super::protocol::normalize_protocol(v);
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    if out.is_empty()
        && let Some(p) = cand.get("protocol").and_then(Value::as_str)
    {
        let norm = super::protocol::normalize_protocol(p);
        if !norm.is_empty() {
            out.push(norm);
        }
    }
    if out.is_empty() {
        out.push("openai_chat".to_string());
    }
    out
}

/// Self-heal `auto_discovered == true` route candidates in place when the corresponding
/// provider model's normalized `protocols` changed (e.g. legacy `["openai"]` -> `["embeddings"]`).
/// Strictly leaves user-created routes (`auto_discovered == false` or absent) untouched.
fn heal_auto_discovered_route_protocols(
    router_settings: &mut Value,
    plugin_id: &str,
    provider_id: &str,
    default_protocols: &[String],
    models: &[ProviderModelItem],
) -> usize {
    let Some(routes) = router_settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut updated = 0usize;
    for route in routes.iter_mut() {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            continue;
        }
        let route_name = route
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            continue;
        };
        for cand in cands.iter_mut() {
            let is_peer = cand.get("target").and_then(Value::as_str) == Some("peer")
                || cand.get("plugin").and_then(Value::as_str) == Some("peer");
            if is_peer {
                continue;
            }
            let cand_plugin = cand
                .get("plugin")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let cand_provider = cand
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if cand_provider != provider_id || (!cand_plugin.is_empty() && cand_plugin != plugin_id)
            {
                continue;
            }
            let cand_model = cand
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&route_name);
            let Some(m) = models
                .iter()
                .find(|item| item.enabled && item.id == cand_model)
            else {
                continue;
            };
            let mut desired = if !m.protocols.is_empty() {
                m.protocols.clone()
            } else if !default_protocols.is_empty() {
                default_protocols.to_vec()
            } else {
                vec!["openai".into()]
            };
            reconcile_model_protocols(&mut desired, &m.supported_apis, default_protocols);
            let mut desired_norm = normalized_unique_protocols(&desired);
            if desired_norm.is_empty() {
                desired_norm.push("openai_chat".to_string());
            }
            let current_norm = candidate_effective_normalized_protocols(cand);
            if current_norm != desired_norm
                && let Some(cand_obj) = cand.as_object_mut()
            {
                cand_obj.remove("protocol");
                cand_obj.insert("protocols".to_string(), json!(desired));
                updated += 1;
            }
        }
    }
    updated
}

fn sync_routes_with_config_for_plugins(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> (Vec<String>, usize) {
    let (added, pruned, _) = sync_routes_with_config_detailed(cfg, entries, active_plugins);
    (added, pruned)
}

fn sync_routes_with_config_detailed(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> (Vec<String>, usize, usize) {
    let mut settings = router_settings_view(cfg);
    let pruned =
        prune_disabled_auto_discovered_routes_for_plugins(&mut settings, cfg, active_plugins);
    let mut healed = 0usize;
    let mut added = Vec::new();
    for entry in entries.iter().filter(|e| {
        e.status == ProviderModelFetchStatus::Ok
            && !e.models.is_empty()
            && !(active_plugins.contains(&e.plugin_id)
                && !has_configured_key(cfg, &e.plugin_id, effective_entry_pool(e)))
    }) {
        let enabled_models: Vec<ProviderModelItem> = entry
            .models
            .iter()
            .filter(|m| cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &m.id))
            .cloned()
            .map(|mut m| {
                m.enabled = true;
                m
            })
            .collect();
        healed += heal_auto_discovered_route_protocols(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.protocols,
            &enabled_models,
        );
        added.extend(merge_discovered_models_into_router_settings(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.pool,
            &entry.protocols,
            &enabled_models,
        ));
    }
    if pruned > 0 || !added.is_empty() || healed > 0 {
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
        cfg.plugin_settings
            .entry(ROUTER_CORE_ID.to_string())
            .or_default()
            .insert("default".to_string(), settings);
    }
    (added, pruned, healed)
}

fn sync_routes_for_entries(
    s: &Shared,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> Result<Vec<String>, GatewayError> {
    let mut preview_cfg = s.config();
    let (preview_added, preview_pruned, preview_healed) =
        sync_routes_with_config_detailed(&mut preview_cfg, entries, active_plugins);
    if preview_added.is_empty() && preview_pruned == 0 && preview_healed == 0 {
        return Ok(Vec::new());
    }
    s.mutate_config("router.models_synced", |cfg| {
        let (added, _, _) = sync_routes_with_config_detailed(cfg, entries, active_plugins);
        Ok(added)
    })
}

pub(crate) fn has_configured_key(
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
) -> bool {
    cfg.keypools
        .get(plugin_id)
        .and_then(|pools| pools.get(pool))
        .is_some_and(|spec| !spec.keys.is_empty())
}

/// 并发刷新全部（或筛选后的）活跃 `provider` 插件模型目录。
///
/// - `filter.force == false`（自动刷新）：跳过未绑 Key 或尚未超过 Fresh TTL 的供应商，做到空闲零请求。
/// - `filter.force == true`（手动刷新）：绕过 TTL 强制拉取目标供应商；若未指定具体供应商，
///   仅拉取已绑 Key 的供应商（显式指定 `(plugin_id, provider_id)` 时即使未绑 Key 也执行尝试并回报明确提示）。
pub(crate) async fn refresh_models(
    s: &Arc<Shared>,
    store: &ProviderModelsStore,
    filter: RefreshFilter,
) -> ProviderModelsResponse {
    let cfg = s.config();
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    let active_set: BTreeSet<String> = provider_plugins.iter().map(|(id, _)| id.clone()).collect();
    store.retain_plugins(&active_set);

    let explicit_target = filter.plugin_id.is_some() && filter.provider_id.is_some();

    let filtered_plugins: Vec<(String, String)> = provider_plugins
        .into_iter()
        .filter(|(id, _)| filter.plugin_id.as_deref().is_none_or(|want| want == id))
        .collect();

    // 1. 并发枚举各活跃 provider 插件导出的 provider 描述符
    let list_futs = filtered_plugins.into_iter().map(|(plugin_id, _)| {
        let s = Arc::clone(s);
        async move {
            let plugin = s.loader.plugin(&plugin_id).await.ok()?;
            let out = plugin
                .call(
                    &CallContext::host().with_budget(PROVIDER_LIST_BUDGET),
                    "provider",
                    "list-providers",
                    b"{}".to_vec(),
                )
                .await
                .ok()?;
            let raw = unwrap_plugin_result(out.value.unwrap_or(Value::Null)).ok()?;
            Some((plugin_id, plugin, parse_provider_descriptors(&raw)))
        }
    });

    let now = now_secs();
    let http = s.http_client();
    let (listed, ()) = tokio::join!(
        futures_util::future::join_all(list_futs),
        store.models_dev.refresh_if_stale(&http, now, filter.force),
    );
    let mut tasks = Vec::new();
    for item in listed.into_iter().flatten() {
        let (plugin_id, plugin, descriptors) = item;
        for desc in descriptors {
            if filter
                .provider_id
                .as_deref()
                .is_some_and(|want| want != desc.id)
            {
                continue;
            }
            let configured = has_configured_key(&cfg, &plugin_id, &desc.pool);
            if !configured && !explicit_target {
                store.remove_entry(&plugin_id, &desc.id);
                continue;
            }
            if !filter.force && !store.is_stale(&plugin_id, &desc.id, now) {
                continue;
            }
            let s = Arc::clone(s);
            let plugin_id = plugin_id.clone();
            let plugin = Arc::clone(&plugin);
            tasks.push(async move {
                let flight_key = format!("{plugin_id}/{}", desc.id);
                let _ = store
                    .flights
                    .run(&flight_key, async {
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": { "pool": desc.pool },
                        }))
                        .unwrap_or_default();
                        let t0 = Instant::now();
                        let call_res = plugin
                            .call(
                                &CallContext::host().with_budget(PROVIDER_MODELS_BUDGET),
                                "provider",
                                "models",
                                args,
                            )
                            .await;
                        let latency_ms = t0.elapsed().as_millis() as u64;
                        let outcome = match call_res {
                            Ok(out) => match unwrap_plugin_result(out.value.unwrap_or(Value::Null))
                            {
                                Ok(val) => Ok(normalize_provider_models(&val, &desc.protocols)),
                                Err((code, msg)) => {
                                    let redacted = redact_observer_text(&s.keypools, &[], &msg);
                                    let status = classify_models_error(code.as_deref(), &redacted);
                                    Err((status, redacted))
                                }
                            },
                            Err(e) => {
                                let redacted =
                                    redact_observer_text(&s.keypools, &[], &e.to_string());
                                Err((ProviderModelFetchStatus::Error, redacted))
                            }
                        };
                        let fetched_now = now_secs();
                        let (entry, changed) = store.record_result(
                            ProviderMeta {
                                plugin_id: &plugin_id,
                                provider_id: &desc.id,
                                label: &desc.name,
                                pool: &desc.pool,
                                protocols: &desc.protocols,
                            },
                            outcome,
                            latency_ms,
                            fetched_now,
                        );
                        if changed {
                            s.emit(
                                "provider.models_updated",
                                json!({
                                    "plugin_id": entry.plugin_id,
                                    "provider_id": entry.provider_id,
                                    "count": entry.models.len(),
                                    "added": entry.added,
                                    "removed": entry.removed,
                                    "fetched_at": entry.fetched_at,
                                }),
                            );
                        }
                        Ok(entry)
                    })
                    .await;
            });
        }
    }

    futures_util::future::join_all(tasks).await;

    let mut snap = store.snapshot_for_active_plugins(now_secs(), &s.config(), &active_set);
    if filter.sync_routes {
        match sync_routes_for_entries(s, &snap.providers, &active_set) {
            Ok(added) if !added.is_empty() => {
                snap.routes_added = added;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "增量同步新发现模型至 router-core 失败");
            }
        }
    }
    snap
}

/// 网关后台定时自动刷新循环（首次检查在一个周期后执行，仅在存在已绑 Key 且过期的供应商时发出请求，随关停信号优雅退出）。
pub(crate) async fn auto_refresh_loop(s: Arc<Shared>, store: Arc<ProviderModelsStore>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + AUTO_REFRESH_POLL_INTERVAL,
        AUTO_REFRESH_POLL_INTERVAL,
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let _ = refresh_models(
                    &s,
                    &store,
                    RefreshFilter {
                        plugin_id: None,
                        provider_id: None,
                        sync_routes: true,
                        force: false,
                    },
                )
                .await;
            }
        }
    }
}

/// 管理面路由：`GET /api/v1/providers/models`（零阻塞读缓存）、`POST /api/v1/providers/models/refresh`（手动强刷）
/// 与 `PUT /api/v1/providers/models/selection`（按供应商启用/停用模型并同步内置路由）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::PROVIDERS_MODELS, get(get_provider_models))
        .route(
            paths::PROVIDERS_MODELS_REFRESH,
            post(refresh_provider_models),
        )
        .route(
            paths::PROVIDERS_MODELS_SELECTION,
            put(update_provider_models_selection),
        )
}

async fn get_provider_models(State(s): State<Arc<Shared>>) -> Json<ProviderModelsResponse> {
    let active_plugins = active_provider_plugins(&s);
    Json(
        s.provider_models
            .snapshot_for_active_plugins(now_secs(), &s.config(), &active_plugins),
    )
}

async fn refresh_provider_models(
    State(s): State<Arc<Shared>>,
    req: Option<Json<RefreshProviderModelsRequest>>,
) -> Json<ProviderModelsResponse> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let filter = RefreshFilter {
        plugin_id: req.plugin_id.filter(|v| !v.trim().is_empty()),
        provider_id: req.provider_id.filter(|v| !v.trim().is_empty()),
        sync_routes: req.sync_routes,
        force: true,
    };
    Json(refresh_models(&s, &s.provider_models, filter).await)
}

async fn update_provider_models_selection(
    State(s): State<Arc<Shared>>,
    Json(req): Json<UpdateProviderModelsSelectionRequest>,
) -> AdminResult<ProviderModelsResponse> {
    let plugin_id = req.plugin_id.trim().to_string();
    let provider_id = req.provider_id.trim().to_string();
    if plugin_id.is_empty() || provider_id.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "plugin_id 与 provider_id 不能为空",
        ));
    }
    let Some(mode) = ModelSelectionMode::parse(&req.mode) else {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("无效的 mode `{}`，仅支持 all 或 allowlist", req.mode),
        ));
    };
    let selection = ProviderModelSelection {
        mode,
        enabled: req.enabled,
        disabled: req.disabled,
    }
    .normalized();
    let active_plugins = active_provider_plugins(&s);
    let entries = s.provider_models.snapshot(now_secs()).providers;
    let added = s.mutate_config("provider.models_selection_updated", |cfg| {
        cfg.set_model_selection(&plugin_id, &provider_id, selection.clone());
        let (added, _) = sync_routes_with_config_for_plugins(cfg, &entries, &active_plugins);
        Ok(added)
    })?;
    let mut snap =
        s.provider_models
            .snapshot_for_active_plugins(now_secs(), &s.config(), &active_plugins);
    snap.routes_added = added;
    let enabled_count = snap
        .providers
        .iter()
        .find(|e| e.plugin_id == plugin_id && e.provider_id == provider_id)
        .map_or(0, |e| e.enabled_count);
    s.emit(
        "provider.models_updated",
        json!({
            "plugin_id": plugin_id,
            "provider_id": provider_id,
            "selection_mode": selection.mode.as_str(),
            "enabled_count": enabled_count,
        }),
    );
    Ok(Json(snap))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn item(id: &str, protocols: &[&str]) -> ProviderModelItem {
        ProviderModelItem {
            id: id.to_string(),
            name: id.to_string(),
            protocols: protocols.iter().map(|s| (*s).to_string()).collect(),
            ..ProviderModelItem::default()
        }
    }

    #[test]
    fn normalize_handles_all_plugin_formats_and_deduplicates() {
        let raw = json!([
            {
                "id": "MiniMax-M4",
                "name": "MiniMax M4",
                "protocols": ["openai", "anthropic"],
                "limit": {"context": 1048536, "output": 262144},
                "preferred_api": "messages",
                "supported_apis": ["chat.completions", "messages"]
            },
            {"id": "MiniMax-M4", "name": "duplicate"},
            {"id": "claude-sonnet-4-6", "display_name": "Claude Sonnet 4.6"},
            "plain-model-id",
            {"id": ""}
        ]);
        let list = normalize_provider_models(&raw, &["openai".into()]);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "MiniMax-M4");
        assert_eq!(list[0].protocols, vec!["openai", "anthropic"]);
        assert_eq!(
            list[0].limit,
            Some(ProviderModelLimit {
                context: Some(1_048_536),
                output: Some(262_144),
            })
        );
        assert_eq!(list[1].name, "Claude Sonnet 4.6");
        assert_eq!(list[1].protocols, vec!["openai"]);
        assert_eq!(list[2].id, "plain-model-id");
    }

    #[test]
    fn swr_cache_persists_recovers_corrupt_and_preserves_models_on_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        // 损坏文件自愈为空缓存
        std::fs::write(dir.path().join(CACHE_FILENAME), b"{broken").expect("corrupt");
        let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
        assert!(store.snapshot(1000).providers.is_empty());
        assert!(store.is_stale("provider-minimax", "minimax-cn", 1000));

        let protocols = vec!["openai".to_string(), "anthropic".to_string()];
        let meta = ProviderMeta {
            plugin_id: "provider-minimax",
            provider_id: "minimax-cn",
            label: "MiniMax CN",
            pool: "minimax-cn",
            protocols: &protocols,
        };

        // 首次拉取成功：落盘并处于 Fresh
        let (entry, changed) = store.record_result(
            meta,
            Ok(vec![item("MiniMax-M4", &["openai", "anthropic"])]),
            120,
            1000,
        );
        assert!(changed);
        assert_eq!(entry.added, vec!["MiniMax-M4"]);
        assert!(!store.is_stale("provider-minimax", "minimax-cn", 1500));
        assert!(store.is_stale("provider-minimax", "minimax-cn", 2800));

        // 重新打开缓存可恢复上次目录
        let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
        let snap = reopened.snapshot(1500);
        assert_eq!(snap.providers.len(), 1);
        assert!(!snap.providers[0].stale);
        assert_eq!(snap.providers[0].models[0].id, "MiniMax-M4");

        // 上游报错：必须保留旧模型列表，只标 stale + error
        let (err_entry, err_changed) = reopened.record_result(
            meta,
            Err((ProviderModelFetchStatus::Error, "上游超时".into())),
            500,
            3000,
        );
        assert!(!err_changed);
        assert!(err_entry.stale);
        assert_eq!(err_entry.status, ProviderModelFetchStatus::Error);
        assert_eq!(err_entry.models.len(), 1);
        assert_eq!(err_entry.models[0].id, "MiniMax-M4");
        assert_eq!(err_entry.fetched_at, 1000);

        // 后续上游新增 MiniMax-M5 并下线 M4：精确 diff
        let (next, next_changed) = reopened.record_result(
            meta,
            Ok(vec![item("MiniMax-M5", &["openai", "anthropic"])]),
            95,
            3100,
        );
        assert!(next_changed);
        assert_eq!(next.added, vec!["MiniMax-M5"]);
        assert_eq!(next.removed, vec!["MiniMax-M4"]);
    }

    #[test]
    fn additive_route_sync_appends_only_missing_models_without_touching_existing() {
        let mut settings = json!({
            "default_route": "MiniMax-M4",
            "aliases": { "fast": "MiniMax-M4" },
            "routes": [
                {
                    "name": "MiniMax-M4",
                    "strategy": "round_robin",
                    "candidates": [{"plugin": "provider-custom", "provider": "custom", "model": "MiniMax-M4"}]
                }
            ]
        });
        let discovered = vec![
            item("MiniMax-M4", &["openai", "anthropic"]),
            item("fast", &["openai"]),
            item("MiniMax-M5", &["openai", "anthropic"]),
        ];
        let added = merge_discovered_models_into_router_settings(
            &mut settings,
            "provider-minimax",
            "minimax-cn",
            "minimax-cn",
            &["openai".into()],
            &discovered,
        );
        assert_eq!(added, vec!["MiniMax-M5"]);
        let routes = settings["routes"].as_array().expect("routes array");
        assert_eq!(routes.len(), 2);
        // 既有用户自定义路由纹丝不动
        assert_eq!(routes[0]["strategy"], "round_robin");
        assert_eq!(routes[0]["candidates"][0]["plugin"], "provider-custom");
        // 新模型以增量方式追加
        assert_eq!(routes[1]["name"], "MiniMax-M5");
        assert_eq!(routes[1]["auto_discovered"], true);
        assert_eq!(routes[1]["candidates"][0]["plugin"], "provider-minimax");
        assert_eq!(routes[1]["candidates"][0]["pool"], "minimax-cn");
        // 再次同步严格幂等
        let second = merge_discovered_models_into_router_settings(
            &mut settings,
            "provider-minimax",
            "minimax-cn",
            "minimax-cn",
            &["openai".into()],
            &discovered,
        );
        assert!(second.is_empty());
        assert_eq!(settings["routes"].as_array().expect("routes").len(), 2);
    }

    #[tokio::test]
    async fn single_flight_deduplicates_concurrent_refreshes() {
        let flight = Arc::new(SingleFlight::<u32>::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let f1 = Arc::clone(&flight);
        let f2 = Arc::clone(&flight);
        let c1 = Arc::clone(&calls);
        let c2 = Arc::clone(&calls);
        let (r1, r2) = tokio::join!(
            f1.run("provider-std/openai", async move {
                c1.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(42)
            }),
            f2.run("provider-std/openai", async move {
                c2.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(42)
            }),
        );
        assert_eq!(r1, Ok(42));
        assert_eq!(r2, Ok(42));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn four_tier_reasoning_effort_tier1_plugin_truth_tier2_fallback_and_clamping() {
        let raw = json!([
            // Tier 1: plugin explicitly reports reasoning_efforts (unordered + default_effort)
            {
                "id": "glm-5.4",
                "reasoning_efforts": ["max", "low", "high", "low"],
                "default_reasoning_effort": "high",
                "capabilities": {"reasoning": true}
            },
            // Tier 1 fallback key: capabilities.reasoning_efforts
            {
                "id": "custom-think",
                "capabilities": {"reasoning": true, "reasoning_efforts": ["xhigh", "medium"]}
            },
            // Tier 2: Claude 3.7 / 4.0..4.5 -> ["high", "max"]
            {"id": "claude-3-7-sonnet-20250219", "capabilities": {"reasoning": true}},
            {"id": "claude-sonnet-4-20250514", "capabilities": {"reasoning": true}},
            {"id": "claude-opus-4-5", "capabilities": {"reasoning": true}},
            // Tier 2: Claude 4.6 -> ["low", "medium", "high", "max"]
            {"id": "anthropic/claude-sonnet-4-6", "capabilities": {"reasoning": true}},
            // Tier 2: Claude 4.7+ / 5+ -> ["low", "medium", "high", "xhigh", "max"]
            {"id": "claude-opus-4-7", "capabilities": {"reasoning": true}},
            {"id": "claude-5-sonnet", "capabilities": {"reasoning": true}},
            // Tier 2: OpenAI Responses gpt-5* / o* -> ["low", "medium", "high", "xhigh"]
            {
                "id": "gpt-5",
                "protocols": ["openai", "openai_responses"],
                "capabilities": {"reasoning": true}
            },
            {
                "id": "o3-mini",
                "supported_apis": ["responses"],
                "capabilities": {"reasoning": true}
            },
            // Tier 2: Generic reasoning model -> ["low", "medium", "high"]
            {"id": "deepseek-r1", "capabilities": {"reasoning": true}},
            // Non-reasoning model ALWAYS stays []
            {"id": "gpt-4o", "capabilities": {"reasoning": false}},
            {
                "id": "gpt-4o-contradictory",
                "capabilities": {"reasoning": false},
                "reasoning_efforts": ["low", "high"],
                "default_reasoning_effort": "high"
            },
            {"id": "claude-3-5-sonnet"},
            {"id": "plain-chat"}
        ]);

        let list = normalize_provider_models(&raw, &["openai".into()]);
        let by_id: BTreeMap<&str, &ProviderModelItem> =
            list.iter().map(|m| (m.id.as_str(), m)).collect();

        assert_eq!(
            by_id["glm-5.4"].reasoning_efforts,
            vec!["low", "high", "max"]
        );
        assert_eq!(
            by_id["glm-5.4"].default_reasoning_effort.as_deref(),
            Some("high")
        );
        assert_eq!(
            by_id["custom-think"].reasoning_efforts,
            vec!["medium", "xhigh"]
        );
        assert_eq!(
            by_id["claude-3-7-sonnet-20250219"].reasoning_efforts,
            vec!["low", "medium", "high", "max"]
        );
        assert_eq!(
            by_id["claude-sonnet-4-20250514"].reasoning_efforts,
            vec!["low", "medium", "high", "max"]
        );
        assert_eq!(
            by_id["claude-opus-4-5"].reasoning_efforts,
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            by_id["anthropic/claude-sonnet-4-6"].reasoning_efforts,
            vec!["low", "medium", "high", "max"]
        );
        assert_eq!(
            by_id["claude-opus-4-7"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            by_id["claude-5-sonnet"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            by_id["gpt-5"].reasoning_efforts,
            vec!["minimal", "low", "medium", "high"]
        );
        assert_eq!(
            by_id["o3-mini"].reasoning_efforts,
            vec!["low", "medium", "high"]
        );
        // DeepSeek R1 is fixed always-on reasoning without discrete effort levels.
        assert!(by_id["deepseek-r1"].reasoning_efforts.is_empty());
        assert!(by_id["gpt-4o"].reasoning_efforts.is_empty());
        assert!(by_id["gpt-4o-contradictory"].reasoning_efforts.is_empty());
        assert_eq!(by_id["gpt-4o-contradictory"].default_reasoning_effort, None);
        assert!(by_id["claude-3-5-sonnet"].reasoning_efforts.is_empty());
        assert!(by_id["plain-chat"].reasoning_efforts.is_empty());

        // Cached legacy item with explicit `capabilities.reasoning = false` is also sanitized on read.
        let mut stale_item = ProviderModelItem {
            id: "stale-chat".into(),
            capabilities: Some(json!({"reasoning": false})),
            reasoning_efforts: vec!["high".into()],
            default_reasoning_effort: Some("high".into()),
            ..ProviderModelItem::default()
        };
        ensure_item_reasoning_efforts(&mut stale_item, &["openai".into()]);
        assert!(stale_item.reasoning_efforts.is_empty());
        assert_eq!(stale_item.default_reasoning_effort, None);

        // Clamping checks
        let glm = &by_id["glm-5.4"].reasoning_efforts;
        assert_eq!(clamp_effort("medium", glm).as_deref(), Some("low"));
        assert_eq!(clamp_effort("xhigh", glm).as_deref(), Some("high"));
        assert_eq!(clamp_effort("max", glm).as_deref(), Some("max"));
        assert_eq!(
            clamp_effort("off", &["none".into(), "high".into()]).as_deref(),
            Some("none")
        );
        assert_eq!(clamp_effort("high", &[]), None);
    }

    #[test]
    fn route_sync_prunes_disabled_auto_discovered_routes_but_preserves_user_routes() {
        let mut cfg = GatewayConfig::default();
        let initial_router = json!({
            "routes": [
                {
                    "name": "user-custom-model",
                    "strategy": "failover",
                    "auto_discovered": false,
                    "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "user-custom-model"}]
                },
                {
                    "name": "gpt-4o-mini",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"}]
                }
            ]
        });
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);
        cfg.sync_router_legacy_mirror();

        let entries = vec![ProviderModelsEntry {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            label: "OpenAI".into(),
            pool: "openai".into(),
            protocols: vec!["openai".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![
                item("user-custom-model", &["openai"]),
                item("gpt-4o-mini", &["openai"]),
                item("gpt-5", &["openai"]),
            ],
            ..ProviderModelsEntry::default()
        }];

        // Allowlist only gpt-5 (disables both user-custom-model and gpt-4o-mini).
        cfg.set_model_selection(
            "provider-std",
            "openai",
            ProviderModelSelection {
                mode: ModelSelectionMode::Allowlist,
                enabled: vec!["gpt-5".into()],
                disabled: vec![],
            },
        );
        let (added, pruned) = sync_routes_with_config(&mut cfg, &entries);
        assert_eq!(added, vec!["gpt-5"]);
        assert_eq!(pruned, 1);

        let names: Vec<&str> = cfg.router.routes.iter().map(|r| r.name.as_str()).collect();
        // User-created route MUST NEVER be deleted, while auto_discovered gpt-4o-mini WAS pruned!
        assert!(names.contains(&"user-custom-model"));
        assert!(!names.contains(&"gpt-4o-mini"));
        assert!(names.contains(&"gpt-5"));
    }

    #[test]
    fn route_sync_preserves_decision_and_candidate_id_description_across_mirror() {
        let mut cfg = GatewayConfig::default();
        let decision_cfg = json!({
            "enabled": true,
            "kind": "systemone",
            "base_url": "https://decision.example.com/v1",
            "model": "jev-latest",
            "pool": "jev-main",
            "timeout_ms": 800,
            "min_confidence": 0.6
        });
        let initial_router = json!({
            "routes": [
                {
                    "name": "smart-coding",
                    "strategy": "failover",
                    "auto_discovered": false,
                    "decision": decision_cfg,
                    "candidates": [
                        {
                            "id": "sonnet-default",
                            "description": "Routine feature work",
                            "supports_images": false,
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "gpt-4o",
                            "protocol": "openai"
                        }
                    ]
                }
            ]
        });
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);
        cfg.sync_router_legacy_mirror();

        let entries = vec![ProviderModelsEntry {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            label: "OpenAI".into(),
            pool: "openai".into(),
            protocols: vec!["openai".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![item("gpt-4o", &["openai"]), item("gpt-5", &["openai"])],
            ..ProviderModelsEntry::default()
        }];

        let (added, pruned) = sync_routes_with_config(&mut cfg, &entries);
        assert_eq!(added, vec!["gpt-4o", "gpt-5"]);
        assert_eq!(pruned, 0);

        let smart = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "smart-coding")
            .expect("smart-coding preserved");
        assert_eq!(smart.decision.as_ref(), Some(&decision_cfg));
        assert_eq!(smart.candidates[0].id.as_deref(), Some("sonnet-default"));
        assert_eq!(
            smart.candidates[0].description.as_deref(),
            Some("Routine feature work")
        );
        assert_eq!(smart.candidates[0].supports_images, Some(false));

        let auto_gpt5 = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "gpt-5")
            .expect("gpt-5 auto-discovered");
        assert_eq!(auto_gpt5.decision, None);
        assert_eq!(auto_gpt5.candidates[0].id, None);
        assert_eq!(auto_gpt5.candidates[0].description, None);

        let legacy = cfg.settings(ROUTER_CORE_ID, "default");
        let legacy_routes = legacy["routes"].as_array().expect("routes array");
        let legacy_smart = legacy_routes
            .iter()
            .find(|r| r["name"] == "smart-coding")
            .expect("legacy smart-coding");
        assert_eq!(legacy_smart["decision"], decision_cfg);
        assert_eq!(legacy_smart["candidates"][0]["id"], "sonnet-default");
        assert_eq!(
            legacy_smart["candidates"][0]["description"],
            "Routine feature work"
        );
        assert_eq!(legacy_smart["candidates"][0]["supports_images"], false);
        let legacy_auto = legacy_routes
            .iter()
            .find(|r| r["name"] == "gpt-5")
            .expect("legacy gpt-5");
        assert!(legacy_auto.get("decision").is_none());
        assert!(legacy_auto["candidates"][0].get("id").is_none());
        assert!(legacy_auto["candidates"][0].get("description").is_none());
    }

    #[test]
    fn provider_qualified_store_lookup_disambiguates_colliding_models_and_respects_visibility() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ProviderModelsStore::open(dir.path());
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-zenmux",
                provider_id: "zenmux-builder",
                label: "ZenMux Builder",
                pool: "zenmux-builder",
                protocols: &["anthropic".into()],
            },
            Ok(vec![item("anthropic/claude-sonnet-4", &["anthropic"])]),
            10,
            1000,
        );
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-copilot",
                provider_id: "copilot",
                label: "GitHub Copilot",
                pool: "copilot",
                protocols: &["openai".into()],
            },
            Ok(vec![item("claude-sonnet-4", &["openai"])]),
            10,
            1000,
        );

        let mut cfg = GatewayConfig::default();
        let (entry, m) = store
            .find_by_provider_qualified(&cfg, "zenmux-builder/anthropic/claude-sonnet-4")
            .expect("zenmux qualified");
        assert_eq!(entry.provider_id, "zenmux-builder");
        assert_eq!(m.id, "anthropic/claude-sonnet-4");

        let (entry2, m2) = store
            .find_by_provider_qualified(&cfg, "copilot/claude-sonnet-4")
            .expect("copilot qualified");
        assert_eq!(entry2.provider_id, "copilot");
        assert_eq!(m2.id, "claude-sonnet-4");

        // Disabling model hides it from provider-qualified resolution.
        cfg.set_model_selection(
            "provider-copilot",
            "copilot",
            ProviderModelSelection {
                mode: ModelSelectionMode::All,
                enabled: vec![],
                disabled: vec!["claude-sonnet-4".into()],
            },
        );
        assert!(
            store
                .find_by_provider_qualified(&cfg, "copilot/claude-sonnet-4")
                .is_none()
        );
    }

    #[test]
    fn active_plugin_snapshot_and_pool_removal_exclude_unconfigured_providers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ProviderModelsStore::open(dir.path());
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-glm",
                provider_id: "glm-bigmodel",
                label: "Zhipu GLM Pay As You Go (CN · BigModel)",
                pool: "glm-bigmodel",
                protocols: &["openai".into()],
            },
            Ok(vec![item("glm-5.4", &["openai"])]),
            15,
            1000,
        );
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-glm",
                provider_id: "glm-bigmodel-coding",
                label: "Zhipu GLM Coding Plan (CN · BigModel)",
                pool: "glm-bigmodel-coding",
                protocols: &["openai".into()],
            },
            Ok(vec![
                item("glm-5.4", &["openai"]),
                item("glm-4.5", &["openai"]),
            ]),
            15,
            1000,
        );

        let mut cfg = GatewayConfig::default();
        let master = zenpie_core::crypto::MasterKey::generate().expect("master key");
        cfg.add_pool_key(
            &master,
            "provider-glm",
            "glm-bigmodel-coding",
            zenpie_core::config::NewPoolKey {
                label: "coding",
                secret: "sk-coding-test",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add coding key");
        cfg.set_model_selection(
            "provider-glm",
            "glm-bigmodel-coding",
            ProviderModelSelection {
                mode: ModelSelectionMode::Allowlist,
                enabled: vec!["glm-5.4".into()],
                disabled: vec![],
            },
        );
        let active_plugins = BTreeSet::from(["provider-glm".to_string()]);

        // Unconfigured sibling `glm-bigmodel` is stripped from snapshot AND rejected by qualified lookup.
        let snap = store.snapshot_for_active_plugins(1000, &cfg, &active_plugins);
        assert_eq!(snap.providers.len(), 1);
        assert_eq!(snap.providers[0].provider_id, "glm-bigmodel-coding");
        assert_eq!(snap.providers[0].enabled_count, 1);
        assert!(
            store
                .find_by_provider_qualified_for_active_plugins(
                    &cfg,
                    &active_plugins,
                    "glm-bigmodel/glm-5.4"
                )
                .is_none()
        );
        assert!(
            store
                .find_by_provider_qualified_for_active_plugins(
                    &cfg,
                    &active_plugins,
                    "glm-bigmodel-coding/glm-5.4"
                )
                .is_some()
        );

        // Route sync only adds enabled models for configured providers, and pool removal prunes auto routes.
        let (added, _) =
            sync_routes_with_config_for_plugins(&mut cfg, &snap.providers, &active_plugins);
        assert_eq!(added, vec!["glm-5.4"]);
        assert_eq!(cfg.router.routes.len(), 1);
        assert_eq!(
            cfg.router.routes[0].candidates[0].provider.as_deref(),
            Some("glm-bigmodel-coding")
        );

        // Removing the last key from `glm-bigmodel-coding` evicts cache + auto routes cleanly.
        let removed_routes =
            prune_unconfigured_pool_routes(&mut cfg, "provider-glm", "glm-bigmodel-coding");
        assert_eq!(removed_routes, 1);
        assert!(cfg.router.routes.is_empty());
        assert_eq!(store.remove_pool("provider-glm", "glm-bigmodel-coding"), 1);
        assert!(
            store
                .snapshot_for_active_plugins(1000, &cfg, &active_plugins)
                .providers
                .is_empty()
        );
    }

    #[test]
    fn supported_apis_responses_promotes_openai_responses_for_tier1_native_routing() {
        let raw = json!([
            {
                "id": "glm-5.3",
                "protocols": ["openai", "anthropic"],
                "supported_apis": ["chat.completions", "Responses"]
            },
            {
                "id": "MiniMax-M2.7",
                "supported_apis": ["chat.completions", "responses"]
            },
            {
                "id": "gpt-5.2",
                "protocols": ["openai", "openai_responses"],
                "supported_apis": ["chat.completions", "responses"]
            },
            {
                "id": "gpt-5.1",
                "protocols": ["openai", "responses"],
                "supported_apis": ["responses"]
            },
            {
                "id": "chat-only",
                "protocols": ["openai"],
                "supported_apis": ["chat.completions"]
            }
        ]);
        let list = normalize_provider_models(&raw, &["openai".into()]);
        assert_eq!(
            list[0].protocols,
            vec!["openai", "anthropic", "openai_responses"]
        );
        assert_eq!(list[1].protocols, vec!["openai", "openai_responses"]);
        // Already present (either canonical `openai_responses` or alias `responses`) -> no duplicate
        assert_eq!(list[2].protocols, vec!["openai", "openai_responses"]);
        assert_eq!(list[3].protocols, vec!["openai", "responses"]);
        // Model without `responses` in `supported_apis` is untouched
        assert_eq!(list[4].protocols, vec!["openai"]);

        // Also promotes legacy cached/constructed items during route sync & store snapshot hydration
        let legacy_item = ProviderModelItem {
            id: "zenmux-gpt-5".into(),
            name: "ZenMux GPT-5".into(),
            protocols: vec!["openai".into()],
            supported_apis: vec!["chat.completions".into(), "RESPONSES".into()],
            enabled: true,
            ..ProviderModelItem::default()
        };
        let mut settings = json!({});
        let added = merge_discovered_models_into_router_settings(
            &mut settings,
            "provider-zenmux",
            "zenmux",
            "zenmux",
            &["openai".into()],
            std::slice::from_ref(&legacy_item),
        );
        assert_eq!(added, vec!["zenmux-gpt-5"]);
        assert_eq!(
            settings["routes"][0]["candidates"][0]["protocols"],
            json!(["openai", "openai_responses"])
        );

        // Verify RouterEngine selects the promoted route as Tier-1 native passthrough on `/v1/responses`
        let router_cfg = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
        let mut engine = zenpie_core::router::RouterEngine::default();
        let selected = engine.select_candidates(
            &router_cfg,
            "zenmux-gpt-5",
            "openai_responses",
            &["openai_chat".to_string()],
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(
            selected[0].protocol.as_deref(),
            Some("openai_responses"),
            "must route natively via Tier-1 openai_responses without falling back to openai_chat translation"
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let store = ProviderModelsStore::open(dir.path());
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-zenmux",
                provider_id: "zenmux",
                label: "ZenMux",
                pool: "zenmux",
                protocols: &["openai".into()],
            },
            Ok(vec![legacy_item]),
            10,
            1000,
        );
        let (_, found) = store
            .find_model("provider-zenmux", "zenmux", "zenmux-gpt-5")
            .expect("found model");
        assert_eq!(found.protocols, vec!["openai", "openai_responses"]);
    }

    #[test]
    fn claude_4_6_and_openai_adaptive_none_classifiers_match_vendor_versions() {
        assert!(is_claude_4_6_model("claude-sonnet-4-6"));
        assert!(is_claude_4_6_model("claude-sonnet-4-6-20260201"));
        assert!(is_claude_4_6_model("anthropic/claude-opus-4.6"));
        assert!(is_claude_4_6_model("claude-sonnet-4-6@20260201"));
        assert!(!is_claude_4_6_model("claude-opus-4-7"));
        assert!(!is_claude_4_6_model("claude-opus-4.7"));
        assert!(!is_claude_4_6_model("claude-sonnet-4-5"));
        assert!(!is_claude_4_6_model("claude-5-sonnet"));

        for adaptive in [
            "gpt-5.1",
            "gpt-5.1-mini",
            "gpt-5.1-2025-11-13",
            "gpt-5.2",
            "gpt-5.3-mini",
            "gpt-6",
            "gpt-6.2",
            "openai/gpt-5.2",
        ] {
            assert!(
                is_openai_adaptive_none_model(adaptive),
                "`{adaptive}` should accept reasoning_effort=none"
            );
        }
        for non_adaptive in [
            "gpt-5",
            "gpt-5-mini",
            "gpt-5.1-codex",
            "gpt-5.1-codex-mini",
            "gpt-5.2-pro",
            "gpt-5.1-chat-latest",
            "gpt-6-codex",
            "gpt-6-pro",
            "gpt-6-chat",
            "gpt-4o",
            "gpt-4.1",
            "o1",
            "o3",
            "o3-mini",
            "o4-mini",
            "deepseek-reasoner",
            "deepseek-chat",
            "glm-5",
            "qwen3-max",
            "MiniMax-M2.5",
            "kimi-k2.5",
            "mistral-large",
            "grok-3",
        ] {
            assert!(
                !is_openai_adaptive_none_model(non_adaptive),
                "`{non_adaptive}` must NOT receive reasoning_effort=none"
            );
        }

        // GLM 5.2+ uses enabled+effort (not adaptive); Claude 4.6+ and MiniMax M3.1+/M4 use adaptive.
        assert!(is_anthropic_adaptive_model("claude-opus-4-7"));
        assert!(is_anthropic_adaptive_model("MiniMax-M3.1-Flash"));
        assert!(is_anthropic_adaptive_model("MiniMax-M4"));
        assert!(!is_anthropic_adaptive_model("glm-5.4"));
        assert!(!is_anthropic_adaptive_model("gemini-4-neon"));
        assert!(is_glm_effort_model("z-ai/glm-5.2"));
        assert!(is_glm_effort_model("glm-5.4"));
        assert!(is_glm_always_thinking_model("glm-5.3"));
        assert!(!is_glm_always_thinking_model("glm-5.2"));
        assert!(is_gemini_4_xhigh_model("google/gemini-4-neon"));
        assert!(is_gemini_4_xhigh_model("gemini-4-hydrogen"));
        assert!(!is_gemini_4_xhigh_model("google/gemini-4-argon"));
    }

    #[test]
    fn models_dev_cache_enriches_all_providers_prefers_maker_and_heals_zenmux() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);

        let catalog_json = json!({
            "anthropic": {
                "models": {
                    "claude-opus-4-7": {
                        "id": "claude-opus-4-7",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "toggle"},
                            {"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}
                        ]
                    },
                    "claude-3-5-sonnet": {
                        "id": "claude-3-5-sonnet",
                        "reasoning": false
                    }
                }
            },
            "openai": {
                "models": {
                    "gpt-5.4": {
                        "id": "gpt-5.4",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["none", "low", "medium", "high", "xhigh"]}
                        ]
                    },
                    "gpt-5.1-codex": {
                        "id": "gpt-5.1-codex",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "medium", "high"]}
                        ]
                    },
                    "gpt-6.2-sol": {
                        "id": "gpt-6.2-sol",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}
                        ]
                    },
                    "gpt-4o": {
                        "id": "gpt-4o",
                        "reasoning": false
                    }
                }
            },
            "google": {
                "models": {
                    "gemini-4-neon": {
                        "id": "gemini-4-neon",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "medium", "high", "xhigh"]}
                        ]
                    },
                    "gemini-2.5-flash": {
                        "id": "gemini-2.5-flash",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "toggle"},
                            {"type": "budget", "min": 0, "max": 24576}
                        ]
                    }
                }
            },
            "deepseek": {
                "models": {
                    "deepseek-v3.2": {
                        "id": "deepseek-v3.2",
                        "reasoning": true,
                        "reasoning_options": [{"type": "toggle"}]
                    },
                    "deepseek-r1": {
                        "id": "deepseek-r1",
                        "reasoning": true
                    }
                }
            },
            "zenmux": {
                "models": {
                    // Intentionally lagging ZenMux catalog entry: maker catalog MUST win.
                    "anthropic/claude-opus-4.7": {
                        "id": "anthropic/claude-opus-4.7",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "medium", "high"]}
                        ]
                    },
                    "openai/gpt-5.4": {
                        "id": "openai/gpt-5.4",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "medium", "high"]}
                        ]
                    },
                    "custom-vendor/zenmux-only-think": {
                        "id": "custom-vendor/zenmux-only-think",
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", "high", "max"]}
                        ]
                    }
                }
            }
        });
        let parsed = parse_models_dev_catalog(&catalog_json);
        store.models_dev.store_catalog(parsed, 1_000);

        // 1. ZenMux with stale 1.0.2 hardcoded guesses & broken `reasoning: false` on gpt-5.1-codex is self-healed.
        let zenmux_models = vec![
            ProviderModelItem {
                id: "anthropic/claude-opus-4.7".into(),
                name: "Claude Opus 4.7".into(),
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "openai/gpt-5.1-codex".into(),
                name: "GPT-5.1 Codex".into(),
                capabilities: Some(json!({"reasoning": false})),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "openai/gpt-6.3-sol".into(),
                name: "GPT-6.3 Sol".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "deepseek/deepseek-r1".into(),
                name: "DeepSeek R1".into(),
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "custom-vendor/zenmux-only-think".into(),
                name: "ZenMux Only".into(),
                ..ProviderModelItem::default()
            },
        ];
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-zenmux",
                provider_id: "zenmux",
                label: "ZenMux",
                pool: "zenmux",
                protocols: &["openai".into()],
            },
            Ok(zenmux_models),
            20,
            1_000,
        );

        // 2. Non-ZenMux custom relay with missing capabilities, bare IDs, and relay prefixes.
        let relay_models = vec![
            ProviderModelItem {
                id: "claude-opus-4-7".into(),
                name: "Claude Opus 4.7".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "[vip]gpt-5.4".into(),
                name: "VIP GPT-5.4".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "openrouter/google/gemini-4-neon".into(),
                name: "Gemini 4 Neon".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "bedrock/us.anthropic.claude-opus-4-7-v1:0".into(),
                name: "Bedrock Opus 4.7".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gemini-2.5-flash".into(),
                name: "Gemini 2.5 Flash".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "deepseek-v3.2".into(),
                name: "DeepSeek V3.2".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-4o".into(),
                name: "GPT-4o".into(),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-3-legacy".into(),
                name: "GPT-3 Legacy".into(),
                ..ProviderModelItem::default()
            },
        ];
        store.record_result(
            ProviderMeta {
                plugin_id: "provider-std",
                provider_id: "my-custom-relay",
                label: "Custom Relay",
                pool: "my-custom-relay",
                protocols: &["openai".into()],
            },
            Ok(relay_models),
            15,
            1_000,
        );

        let snap = store.snapshot(1_010);
        let zm_map: BTreeMap<&str, &ProviderModelItem> = snap
            .providers
            .iter()
            .find(|p| p.provider_id == "zenmux")
            .expect("zenmux provider")
            .models
            .iter()
            .map(|m| (m.id.as_str(), m))
            .collect();
        // Maker catalog beats lagging ZenMux catalog AND heals stale cached efforts.
        assert_eq!(
            zm_map["anthropic/claude-opus-4.7"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        // Broken `reasoning: false` on gpt-5.1-codex healed via models.dev.
        assert!(capabilities_has_reasoning(
            &zm_map["openai/gpt-5.1-codex"].capabilities
        ));
        assert_eq!(
            zm_map["openai/gpt-5.1-codex"].reasoning_efforts,
            vec!["low", "medium", "high"]
        );
        // Unseen future model gpt-6.3-sol inherits from gpt-6.2-sol via versionless kin.
        assert_eq!(
            zm_map["openai/gpt-6.3-sol"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        // Fixed-thinking DeepSeek R1 healed to [] (no fake effort dropdown).
        assert!(zm_map["deepseek/deepseek-r1"].reasoning_efforts.is_empty());
        // Provider-specific ZenMux catalog fallback works when maker catalog lacks model.
        assert_eq!(
            zm_map["custom-vendor/zenmux-only-think"].reasoning_efforts,
            vec!["low", "high", "max"]
        );

        let relay_map: BTreeMap<&str, &ProviderModelItem> = snap
            .providers
            .iter()
            .find(|p| p.provider_id == "my-custom-relay")
            .expect("custom relay provider")
            .models
            .iter()
            .map(|m| (m.id.as_str(), m))
            .collect();
        assert!(capabilities_has_reasoning(
            &relay_map["claude-opus-4-7"].capabilities
        ));
        assert_eq!(
            relay_map["claude-opus-4-7"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(capabilities_has_reasoning(
            &relay_map["[vip]gpt-5.4"].capabilities
        ));
        assert_eq!(
            relay_map["[vip]gpt-5.4"].reasoning_efforts,
            vec!["none", "low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            relay_map["openrouter/google/gemini-4-neon"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            relay_map["bedrock/us.anthropic.claude-opus-4-7-v1:0"].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            relay_map["gemini-2.5-flash"].reasoning_efforts,
            vec!["none", "low", "medium", "high", "max"]
        );
        assert_eq!(
            relay_map["deepseek-v3.2"].reasoning_efforts,
            vec!["none", "high"]
        );
        assert!(relay_map["gpt-4o"].reasoning_efforts.is_empty());
        // Older generation model must NOT kin-inherit from newer GPT-5/6.
        assert!(relay_map["gpt-3-legacy"].reasoning_efforts.is_empty());

        // Persisted models-dev-efforts.json survives reopening store and overrides stale static fallbacks on provider-std.
        let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
        let (_, found) = reopened
            .find_model("provider-std", "my-custom-relay", "[vip]gpt-5.4")
            .expect("found cached relay model");
        assert_eq!(
            found.reasoning_efforts,
            vec!["none", "low", "medium", "high", "xhigh"]
        );
        // Provider-std with stale hardcoded efforts is upgraded by live models.dev while keeping custom models intact.
        reopened.record_result(
            ProviderMeta {
                plugin_id: "provider-std",
                provider_id: "openai",
                label: "OpenAI",
                pool: "openai",
                protocols: &["openai".into()],
            },
            Ok(vec![
                ProviderModelItem {
                    id: "gpt-5.4".into(),
                    name: "GPT-5.4".into(),
                    capabilities: Some(json!({"reasoning": true})),
                    reasoning_efforts: vec!["low".into(), "high".into()],
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "my-private-think".into(),
                    name: "Private Think".into(),
                    capabilities: Some(json!({"reasoning": true})),
                    reasoning_efforts: vec!["medium".into(), "xhigh".into()],
                    ..ProviderModelItem::default()
                },
            ]),
            10,
            1_020,
        );
        let (_, upgraded) = reopened
            .find_model("provider-std", "openai", "gpt-5.4")
            .expect("upgraded gpt-5.4");
        assert_eq!(
            upgraded.reasoning_efforts,
            vec!["none", "low", "medium", "high", "xhigh"]
        );
        let (_, private) = reopened
            .find_model("provider-std", "openai", "my-private-think")
            .expect("private model");
        assert_eq!(private.reasoning_efforts, vec!["medium", "xhigh"]);
        // Codex alignment checks: gpt-5.1-codex-max includes xhigh; gpt-5.3-codex accepts none; MiniMax M3 supports off.
        assert_eq!(
            fallback_reasoning_efforts("gpt-5.1-codex-max", &[], None, &[], &None),
            vec!["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            fallback_reasoning_efforts("gpt-5-codex", &[], None, &[], &None),
            vec!["low", "medium", "high"]
        );
        assert!(is_openai_adaptive_none_model("gpt-5.3-codex"));
        assert!(!is_minimax_fixed_thinking_model("MiniMax-M3"));
        assert!(is_minimax_fixed_thinking_model("MiniMax-M3.1-Flash"));
        assert!(is_minimax_fixed_thinking_model("MiniMax-M4"));
    }

    #[test]
    fn supported_apis_derives_passthrough_protocols_strips_default_openai_and_clears_reasoning() {
        for (raw_api, expected_proto) in [
            ("chat.completions", "openai_chat"),
            ("chat_completions", "openai_chat"),
            ("chat", "openai_chat"),
            ("openai_chat", "openai_chat"),
            ("/v1/chat/completions", "openai_chat"),
            ("responses", "openai_responses"),
            ("/v1/responses", "openai_responses"),
            ("openai_responses", "openai_responses"),
            ("messages", "anthropic"),
            ("/v1/messages", "anthropic"),
            ("anthropic", "anthropic"),
            ("generateContent", "gemini"),
            ("/v1beta/streamGenerateContent", "gemini"),
            ("gemini", "gemini"),
            ("embeddings", "embeddings"),
            ("/v1/embeddings", "embeddings"),
            ("/embedding", "embeddings"),
            ("openai_embeddings", "embeddings"),
            ("OPENAI-EMBEDDINGS", "embeddings"),
            ("rerank", "rerank"),
            ("/v1/reranking", "rerank"),
            ("openai_rerank", "rerank"),
            ("COHERE_RERANK", "rerank"),
            ("systemone", "systemone"),
            ("/v1/system_one", "systemone"),
            ("system-one", "systemone"),
            ("decisions", "systemone"),
            ("decision", "systemone"),
            ("JEV", "systemone"),
        ] {
            assert_eq!(
                protocol_from_supported_api(raw_api),
                Some(expected_proto),
                "supported_api `{raw_api}`"
            );
        }

        let raw = json!([
            // Pure passthrough via supported_apis (plugin returned default `protocols: ["openai"]` + spurious reasoning)
            {
                "id": "text-embedding-3-large",
                "protocols": ["openai"],
                "supported_apis": ["/v1/embeddings"],
                "capabilities": {"reasoning": true},
                "reasoning_efforts": ["low", "high"],
                "default_reasoning_effort": "high"
            },
            {
                "id": "bge-reranker-v2-m3",
                "supported_apis": ["cohere_rerank", "reranking"],
                "capabilities": {"reasoning": true}
            },
            {
                "id": "jev-decision-v1",
                "protocols": ["openai_chat"],
                "supported_apis": ["/v1/decisions"]
            },
            // Multi-passthrough without chat
            {
                "id": "multi-rag",
                "protocols": ["openai"],
                "supported_apis": ["embedding", "/v1/rerank"]
            },
            // Pure passthrough declared directly via `protocols` (no `supported_apis`)
            {
                "id": "direct-embed",
                "protocols": ["embeddings"],
                "capabilities": {"reasoning": true},
                "reasoning_efforts": ["medium", "high"],
                "default_reasoning_effort": "medium"
            },
            // Hybrid chat + passthrough model keeps chat protocols + reasoning efforts and appends passthrough
            {
                "id": "omni-chat-embed",
                "protocols": ["openai"],
                "supported_apis": ["chat.completions", "responses", "/v1/embeddings"],
                "capabilities": {"reasoning": true}
            }
        ]);

        let list = normalize_provider_models(&raw, &["openai".into()]);
        let by_id: BTreeMap<&str, &ProviderModelItem> =
            list.iter().map(|m| (m.id.as_str(), m)).collect();

        assert_eq!(
            by_id["text-embedding-3-large"].protocols,
            vec!["embeddings"]
        );
        assert!(by_id["text-embedding-3-large"].reasoning_efforts.is_empty());
        assert_eq!(
            by_id["text-embedding-3-large"].default_reasoning_effort,
            None
        );

        assert_eq!(by_id["bge-reranker-v2-m3"].protocols, vec!["rerank"]);
        assert!(by_id["bge-reranker-v2-m3"].reasoning_efforts.is_empty());

        assert_eq!(by_id["jev-decision-v1"].protocols, vec!["systemone"]);
        assert!(by_id["jev-decision-v1"].reasoning_efforts.is_empty());

        assert_eq!(by_id["multi-rag"].protocols, vec!["embeddings", "rerank"]);
        assert!(by_id["multi-rag"].reasoning_efforts.is_empty());

        assert_eq!(by_id["direct-embed"].protocols, vec!["embeddings"]);
        assert!(by_id["direct-embed"].reasoning_efforts.is_empty());
        assert_eq!(by_id["direct-embed"].default_reasoning_effort, None);

        assert_eq!(
            by_id["omni-chat-embed"].protocols,
            vec!["openai", "openai_responses", "embeddings"]
        );
        assert_eq!(
            by_id["omni-chat-embed"].reasoning_efforts,
            vec!["low", "medium", "high"]
        );
    }

    #[test]
    fn route_sync_self_heals_auto_discovered_passthrough_routes_without_touching_user_routes() {
        let mut cfg = GatewayConfig::default();
        let initial_router = json!({
            "routes": [
                {
                    "name": "text-embedding-3-large",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [{
                        "target": "provider",
                        "plugin": "provider-zenmux",
                        "provider": "zenmux",
                        "pool": "zenmux",
                        "model": "text-embedding-3-large",
                        "protocols": ["openai"]
                    }]
                },
                {
                    "name": "bge-reranker-v2",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [{
                        "target": "provider",
                        "plugin": "provider-zenmux",
                        "provider": "zenmux",
                        "pool": "zenmux",
                        "model": "bge-reranker-v2",
                        "protocol": "openai"
                    }]
                },
                {
                    "name": "jev-user-custom",
                    "strategy": "round_robin",
                    "auto_discovered": false,
                    "candidates": [{
                        "target": "provider",
                        "plugin": "provider-zenmux",
                        "provider": "zenmux",
                        "pool": "zenmux",
                        "model": "jev-user-custom",
                        "protocols": ["openai"]
                    }]
                }
            ]
        });
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);
        cfg.sync_router_legacy_mirror();

        let entries = vec![ProviderModelsEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux".into(),
            label: "ZenMux".into(),
            pool: "zenmux".into(),
            protocols: vec!["openai".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![
                ProviderModelItem {
                    id: "text-embedding-3-large".into(),
                    name: "text-embedding-3-large".into(),
                    protocols: vec!["openai".into()],
                    supported_apis: vec!["embeddings".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "bge-reranker-v2".into(),
                    name: "bge-reranker-v2".into(),
                    protocols: vec!["rerank".into()],
                    supported_apis: vec!["rerank".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "jev-user-custom".into(),
                    name: "jev-user-custom".into(),
                    protocols: vec!["systemone".into()],
                    supported_apis: vec!["systemone".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }];

        let (added, pruned, healed) =
            sync_routes_with_config_detailed(&mut cfg, &entries, &BTreeSet::new());
        assert!(added.is_empty());
        assert_eq!(pruned, 0);
        assert_eq!(healed, 2);

        let embed_route = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "text-embedding-3-large")
            .expect("embed route");
        assert_eq!(embed_route.candidates[0].protocols, vec!["embeddings"]);
        assert_eq!(embed_route.candidates[0].protocol, None);

        let rerank_route = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "bge-reranker-v2")
            .expect("rerank route");
        assert_eq!(rerank_route.candidates[0].protocols, vec!["rerank"]);
        assert_eq!(rerank_route.candidates[0].protocol, None);

        // User-created route (`auto_discovered == false`) MUST remain untouched!
        let user_route = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "jev-user-custom")
            .expect("user route");
        assert_eq!(user_route.strategy, "round_robin");
        assert_eq!(user_route.candidates[0].protocols, vec!["openai"]);

        // Second sync is strictly idempotent (`healed == 0`).
        let (_, _, healed_again) =
            sync_routes_with_config_detailed(&mut cfg, &entries, &BTreeSet::new());
        assert_eq!(healed_again, 0);
    }

    #[test]
    fn parse_model_web_search_capability_normalizes_protocols_and_quirks() {
        let cap = parse_model_web_search_capability(Some(&json!({
            "protocols": ["Messages", "openai-responses", "anthropic"],
            "with_function_tools": true,
            "quirks": ["Omit_Include_Sources", "omit_include_sources"]
        })))
        .expect("web_search cap");
        assert_eq!(cap.protocols, vec!["anthropic", "openai_responses"]);
        assert!(cap.with_function_tools);
        assert_eq!(cap.quirks, vec!["omit_include_sources"]);

        let empty = parse_model_web_search_capability(Some(&json!({
            "protocols": [],
            "with_function_tools": false,
            "quirks": []
        })))
        .expect("explicit empty cap");
        assert!(empty.protocols.is_empty());
        assert!(!empty.with_function_tools);
    }
}
