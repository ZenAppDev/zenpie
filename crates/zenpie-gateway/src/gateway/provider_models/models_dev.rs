//! 宿主侧 `models.dev` 推理能力目录缓存与多供应商模型档位富化。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_api::ProviderModelItem;
use zenpie_x::{SingleFlight, now_unix_secs};

pub(super) use super::web_search::enrich_item_web_search;

use super::reasoning::{
    OfflineReasoningProfile, bare_model_id, capabilities_disables_reasoning,
    capabilities_has_reasoning, efforts_vec, is_openai_o_series, is_pure_passthrough_protocols,
    normalize_effort_list, offline_reasoning_profile, reconcile_model_protocols,
};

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
pub(super) enum ModelsDevReasoning {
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
pub(super) struct ModelsDevCache {
    cache_path: PathBuf,
    data: Mutex<ModelsDevCacheFile>,
    flights: SingleFlight<()>,
}

pub(super) fn parse_models_dev_catalog(
    raw: &Value,
) -> BTreeMap<String, BTreeMap<String, ModelsDevReasoning>> {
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
fn build_vendor_catalog_keys(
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

/// Normalize any `provider_id` into ordered `models.dev` catalog keys, stripping trailing
/// plan/region suffixes right-to-left (e.g. `zenmux-builder` -> `zenmux`,
/// `openrouter-enterprise` -> `openrouter`, `minimax-cn-coding-plan` -> `minimax-cn` -> `minimax`).
fn normalize_provider_catalog_key(provider_id: &str) -> Vec<String> {
    let lower = provider_id.trim().to_ascii_lowercase();
    let mut keys = Vec::new();
    if lower.is_empty() {
        return keys;
    }
    let push_uniq = |list: &mut Vec<String>, val: &str| {
        if !val.is_empty() && !list.iter().any(|existing| existing == val) {
            list.push(val.to_string());
        }
    };
    if lower == "copilot" || lower == "github-copilot" || lower.starts_with("copilot-") {
        push_uniq(&mut keys, "github-copilot");
    }
    if let Some(maker) = normalize_maker_catalog(&lower) {
        for &k in maker_catalog_keys(maker) {
            push_uniq(&mut keys, k);
        }
    }
    push_uniq(&mut keys, &lower);
    let mut cur = lower.as_str();
    while let Some((prefix, _)) = cur.rsplit_once('-') {
        if prefix.is_empty() {
            break;
        }
        push_uniq(&mut keys, prefix);
        if let Some(maker) = normalize_maker_catalog(prefix) {
            for &k in maker_catalog_keys(maker) {
                push_uniq(&mut keys, k);
            }
        }
        cur = prefix;
    }
    keys
}

/// Multi-vendor aggregator catalogs in `models.dev` (deprioritized behind direct maker
/// catalogs during Priority 4 cross-catalog fallback).
const AGGREGATOR_CATALOGS: &[&str] = &[
    "openrouter",
    "vercel",
    "cloudflare-ai-gateway",
    "opencode",
    "kilo",
    "nano-gpt",
    "zenmux",
    "github-copilot",
    "github-models",
    "requesty",
    "togetherai",
    "fireworks-ai",
    "siliconflow",
    "siliconflow-cn",
    "poe",
    "abacus",
    "302ai",
];

/// Mainstream aggregator catalogs inspected for `<any_vendor>/<cand>` entries as a last resort.
const MAJOR_AGGREGATOR_CATALOGS: &[&str] = &[
    "openrouter",
    "vercel",
    "cloudflare-ai-gateway",
    "opencode",
    "kilo",
    "nano-gpt",
];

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
    pub(super) fn open(cache_dir: &Path) -> Self {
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

    pub(super) fn save_catalog(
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

    pub(super) async fn refresh_if_stale(&self, client: &reqwest::Client, now: u64, force: bool) {
        if !self.should_refresh(now, force) {
            return;
        }
        let _ = self
            .flights
            .run_str("models_dev", async {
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
                self.save_catalog(parsed, now_unix_secs());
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

        let vendor_keys = build_vendor_catalog_keys(explicit_vendor, &makers);

        // Priority 1: Maker / dynamic explicit-vendor catalog(s) — always wins over lagging
        // aggregator catalogs like `zenmux` or `openrouter`.
        for cat_key in &vendor_keys {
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

        // Priority 2: Provider-specific catalog (with right-to-left suffix stripping, e.g.
        // `zenmux-builder` -> `zenmux`, `openrouter-enterprise` -> `openrouter`).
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

        let is_known_non_reasoning = matches!(
            offline_reasoning_profile(&bare),
            Some(OfflineReasoningProfile::NonReasoning)
        );

        // Priority 3: Versionless kin inheritance inside maker / dynamic vendor catalog
        // (only from version <= query version, never for known non-reasoning models).
        if !is_known_non_reasoning
            && let Some((want_kin, want_ver)) = versionless_kin_and_version(&bare)
        {
            let mut best: Option<(Vec<u32>, &ModelsDevReasoning)> = None;
            for cat_key in &vendor_keys {
                let Some(models) = guard.providers.get(cat_key) else {
                    continue;
                };
                for (k, entry) in models {
                    if !entry.is_inheritable_kin() {
                        continue;
                    }
                    let k_bare = bare_model_id(k);
                    let Some((cand_kin, cand_ver)) = versionless_kin_and_version(&k_bare) else {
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
            if let Some((_, entry)) = best {
                return Some(entry.to_match());
            }
        }

        // Priority 4: Cross-catalog global fallback for unprefixed models on custom relays
        // (`provider-std`, `opendesign`, self-hosted proxies) when neither vendor nor provider
        // catalog matched directly.
        if !is_known_non_reasoning {
            // 4a: Exact bare model key in any catalog; prefer direct maker catalogs over
            // aggregators, and richer explicit `Effort` ladders over narrower ones.
            let mut best_bare: Option<((bool, usize), &ModelsDevReasoning)> = None;
            for (prov_key, models) in &guard.providers {
                let is_maker_catalog = !AGGREGATOR_CATALOGS.contains(&prov_key.as_str());
                for cand in &cands {
                    if let Some(entry @ ModelsDevReasoning::Effort { values }) = models.get(cand)
                        && !values.is_empty()
                    {
                        let rank = (is_maker_catalog, values.len());
                        if best_bare
                            .as_ref()
                            .is_none_or(|(best_rank, _)| rank > *best_rank)
                        {
                            best_bare = Some((rank, entry));
                        }
                    }
                }
            }
            if let Some((_, entry)) = best_bare {
                return Some(entry.to_match());
            }

            // 4b: `<any_vendor>/<cand>` inside mainstream aggregator catalogs, prioritizing exact
            // explicit_vendor matches over cross-vendor entries even if another vendor has more levels.
            let mut best_agg: Option<((bool, usize), &ModelsDevReasoning)> = None;
            for &agg_key in MAJOR_AGGREGATOR_CATALOGS {
                let Some(models) = guard.providers.get(agg_key) else {
                    continue;
                };
                for (k, entry) in models {
                    let ModelsDevReasoning::Effort { values } = entry else {
                        continue;
                    };
                    if values.is_empty() {
                        continue;
                    }
                    if let Some((head, tail)) = k.rsplit_once('/')
                        && cands.iter().any(|c| c == tail)
                    {
                        let vendor_match = explicit_vendor.is_some_and(|ev| head == ev);
                        let rank = (vendor_match, values.len());
                        if best_agg
                            .as_ref()
                            .is_none_or(|(best_rank, _)| rank > *best_rank)
                        {
                            best_agg = Some((rank, entry));
                        }
                    }
                }
            }
            if let Some((_, entry)) = best_agg {
                return Some(entry.to_match());
            }
        }

        None
    }
}

pub(super) fn ensure_capabilities_reasoning(capabilities: &mut Option<Value>, enabled: bool) {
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
pub(super) fn ensure_item_reasoning_efforts(
    item: &mut ProviderModelItem,
    fallback_protocols: &[String],
) {
    enrich_item_reasoning(item, "", "", fallback_protocols, None);
}

pub(super) fn enrich_item_reasoning(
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

    let provider_lower = provider_id.trim().to_ascii_lowercase();
    let is_catalog_aggregator = matches!(
        plugin_id,
        "provider-zenmux"
            | "provider-openrouter"
            | "provider-opendesign"
            | "provider-std"
            | "provider-copilot"
            | "provider-minimax"
    ) || provider_lower == "zenmux"
        || provider_lower.starts_with("zenmux-")
        || provider_lower == "openrouter"
        || provider_lower.starts_with("openrouter-")
        || provider_lower == "opendesign"
        || provider_lower.starts_with("opendesign-")
        || provider_lower == "copilot"
        || provider_lower == "github-copilot";
    let existing = normalize_effort_list(&item.reasoning_efforts);
    let is_generic_fallback = existing.len() == 3
        && existing[0] == "low"
        && existing[1] == "medium"
        && existing[2] == "high";

    // 1. Live `models.dev` enrichment (universal across all providers; overrides static fallbacks
    //    on multi-vendor aggregator / built-in catalog providers and upgrades stale generic
    //    `["low", "medium", "high"]` cached entries on every provider).
    if let Some(md_match) = models_dev.and_then(|cache| cache.lookup(provider_id, &item.id)) {
        match md_match {
            ModelsDevMatch::Reasoning { efforts } => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                if existing.is_empty()
                    || is_catalog_aggregator
                    || (is_generic_fallback && !efforts.is_empty())
                {
                    item.reasoning_efforts = efforts;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            ModelsDevMatch::Disabled => {
                if is_catalog_aggregator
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
        if is_catalog_aggregator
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

    if existing.is_empty() || is_catalog_aggregator || is_generic_fallback {
        match offline_reasoning_profile(&item.id) {
            Some(OfflineReasoningProfile::Reasoning(efforts)) => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                if existing.is_empty() || is_catalog_aggregator || !efforts.is_empty() {
                    item.reasoning_efforts = efforts;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            Some(OfflineReasoningProfile::NonReasoning) => {
                if existing.is_empty() || is_catalog_aggregator {
                    item.reasoning_efforts.clear();
                    item.default_reasoning_effort = None;
                } else {
                    item.reasoning_efforts = existing;
                }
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
