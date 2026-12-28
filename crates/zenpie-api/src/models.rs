use std::collections::{BTreeMap, BTreeSet};

use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

use crate::{ModelWebSearchCapability, default_true};

pub const EFFORT_ORDER: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

pub fn is_canonical_effort(raw: &str) -> bool {
    let norm = raw.trim().to_ascii_lowercase();
    EFFORT_ORDER.contains(&norm.as_str())
}

pub fn effort_rank(level: &str) -> Option<usize> {
    EFFORT_ORDER.iter().position(|&e| e == level)
}

pub fn normalize_effort_list(raw: &[String]) -> Vec<String> {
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

pub fn clamp_effort(desired: &str, supported: &[String]) -> Option<String> {
    if supported.is_empty() {
        return None;
    }
    let norm = desired.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "default" {
        return None;
    }
    let find = |target: &str| {
        supported
            .iter()
            .map(|s| s.trim())
            .find(|s| s.eq_ignore_ascii_case(target))
            .map(str::to_string)
    };
    if let Some(m) = find(&norm) {
        return Some(m);
    }
    let alias = match norm.as_str() {
        "off" => Some("none"),
        "none" => Some("off"),
        _ => None,
    };
    if let Some(m) = alias.and_then(find) {
        return Some(m);
    }
    let want_rank = effort_rank(&norm)?;
    let wants_off = alias.is_some();
    supported
        .iter()
        .filter_map(|candidate| {
            let trimmed = candidate.trim();
            let low = trimmed.to_ascii_lowercase();
            if !wants_off && matches!(low.as_str(), "off" | "none") {
                return None;
            }
            let rank = effort_rank(&low)?;
            Some((want_rank.abs_diff(rank), rank, trimmed))
        })
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
        .map(|(_, _, s)| s.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderQuotaStatus {
    Ok,
    Unconfigured,
    #[default]
    Unsupported,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ProviderQuotaWindow {
    pub name: String,
    #[deser(skip_serializing_if = Option::is_none)]
    pub used: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub limit: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub usage_percent: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub resets_at: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub remaining_resets: Option<u64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub unit: Option<String>,
    pub aside: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ProviderQuotaSnapshot {
    #[deser(alias = "provider_id", skip_serializing_if = Option::is_none)]
    pub plan: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub label: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub tier: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub unit: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub account_status: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub healthy: Option<bool>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub warning: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub expires_at: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub currency: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub balance: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub display: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub top_up: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub bonus: Option<f64>,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub windows: Vec<ProviderQuotaWindow>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaEntry {
    pub plugin_id: String,
    pub provider_id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub quota_pool: Option<String>,
    #[deser(default)]
    pub status: ProviderQuotaStatus,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub quota: Option<ProviderQuotaSnapshot>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub message: Option<String>,
    #[deser(default)]
    pub latency_ms: u64,
    #[deser(default)]
    pub fetched_at: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub node_id: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub node_name: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub node_zone: Option<crate::NetworkZone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RefreshProviderQuotaRequest {
    pub plugin_id: String,
    pub provider_id: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct RemoteQuotaNodeStatus {
    pub node_id: String,
    pub node_name: String,
    pub zone: crate::NetworkZone,
    pub reachable: bool,
    pub fetched_at: u64,
    #[deser(skip_serializing_if = Option::is_none)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ProviderQuotaResponse {
    pub fetched_at: u64,
    pub entries: Vec<ProviderQuotaEntry>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub remote_nodes: Vec<RemoteQuotaNodeStatus>,
}

pub const PROVIDER_QUOTA_TTL_SECS: u64 = 5 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderModelFetchStatus {
    #[default]
    Ok,
    Unconfigured,
    Unsupported,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ProviderModelLimit {
    #[deser(skip_serializing_if = Option::is_none)]
    pub context: Option<u64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub output: Option<u64>,
}

fn default_selection_mode_all() -> String {
    "all".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelItem {
    pub id: String,
    #[deser(default)]
    pub name: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub owned_by: Option<String>,
    #[deser(default)]
    pub protocols: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub limit: Option<ProviderModelLimit>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub capabilities: Option<Value>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub preferred_api: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub supported_apis: Vec<String>,
    #[deser(default = default_true())]
    pub enabled: bool,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub reasoning_efforts: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub default_reasoning_effort: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub web_search: Option<ModelWebSearchCapability>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub provider_slug: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub provider_name: Option<String>,
}

impl Default for ProviderModelItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            owned_by: None,
            protocols: Vec::new(),
            limit: None,
            capabilities: None,
            preferred_api: None,
            supported_apis: Vec::new(),
            enabled: true,
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            web_search: None,
            provider_slug: None,
            provider_name: None,
        }
    }
}

fn is_media_tag(s: &str) -> bool {
    matches!(
        s.trim().to_ascii_lowercase().as_str(),
        "images" | "image" | "videos" | "video"
    )
}

impl ProviderModelItem {
    pub fn output_modalities(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |raw: &str| {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        };
        let mut push_arr = |arr: &[Value]| {
            for item in arr.iter().filter_map(Value::as_str) {
                push(item);
            }
        };
        if let Some(caps) = &self.capabilities {
            if let Some(arr) = caps.get("output_modalities").and_then(Value::as_array) {
                push_arr(arr);
            }
            match caps.get("output") {
                Some(Value::Array(arr)) => push_arr(arr),
                Some(Value::Object(map)) => {
                    for (k, _) in map.iter().filter(|(_, v)| v.as_bool() == Some(true)) {
                        push(k);
                    }
                }
                _ => {}
            }
        }
        for api in self.supported_apis.iter().chain(&self.protocols) {
            match api.trim().to_ascii_lowercase().as_str() {
                "images" | "image" => push("image"),
                "videos" | "video" => push("video"),
                _ => {}
            }
        }
        out
    }

    pub fn supports_output_modality(&self, modality: &str) -> bool {
        let want = modality.trim().to_ascii_lowercase();
        !want.is_empty() && self.output_modalities().iter().any(|m| m == &want)
    }

    pub fn supports_media_generation(&self) -> bool {
        let mods = self.output_modalities();
        if mods.iter().any(|m| m == "image" || m == "video") {
            return true;
        }
        (!self.protocols.is_empty() && self.protocols.iter().all(|p| is_media_tag(p)))
            || (!self.supported_apis.is_empty()
                && self.supported_apis.iter().all(|a| is_media_tag(a)))
    }

    pub fn media_kinds(&self) -> Vec<&'static str> {
        let mods = self.output_modalities();
        let mut kinds = Vec::new();
        for (kind, alias) in [("image", "images"), ("video", "videos")] {
            let hit = |s: &str| {
                let t = s.trim();
                t.eq_ignore_ascii_case(kind)
                    || t.eq_ignore_ascii_case(alias)
                    || contains_ascii_ci(t, kind)
            };
            if mods.iter().any(|m| m == kind)
                || self.protocols.iter().any(|p| hit(p))
                || self.supported_apis.iter().any(|a| hit(a))
            {
                kinds.push(kind);
            }
        }
        kinds
    }

    pub fn pricing(&self) -> Option<crate::ModelPricing> {
        let caps = self.capabilities.as_ref()?;
        crate::ModelPricing::from_json(caps.get("pricing").or_else(|| caps.get("cost"))?)
    }

    pub fn is_media_only_model(&self) -> bool {
        let mods = self.output_modalities();
        if mods.iter().any(|m| m == "image" || m == "video") && !mods.iter().any(|m| m == "text") {
            return true;
        }
        (!self.protocols.is_empty() && self.protocols.iter().all(|p| is_media_tag(p)))
            || (!self.supported_apis.is_empty()
                && self.supported_apis.iter().all(|a| is_media_tag(a)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsEntry {
    pub plugin_id: String,
    pub provider_id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default)]
    pub pool: String,
    #[deser(default)]
    pub protocols: Vec<String>,
    #[deser(default)]
    pub status: ProviderModelFetchStatus,
    #[deser(default)]
    pub models: Vec<ProviderModelItem>,
    #[deser(default)]
    pub fetched_at: u64,
    #[deser(default)]
    pub stale: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub error: Option<String>,
    #[deser(default)]
    pub latency_ms: u64,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub added: Vec<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub removed: Vec<String>,
    #[deser(default = default_selection_mode_all())]
    pub selection_mode: String,
    #[deser(default)]
    pub enabled_count: usize,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub preferred_protocol: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub custom_models: Vec<String>,
}

impl Default for ProviderModelsEntry {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            label: String::new(),
            pool: String::new(),
            protocols: Vec::new(),
            status: ProviderModelFetchStatus::default(),
            models: Vec::new(),
            fetched_at: 0,
            stale: false,
            error: None,
            latency_ms: 0,
            added: Vec::new(),
            removed: Vec::new(),
            selection_mode: default_selection_mode_all(),
            enabled_count: 0,
            preferred_protocol: None,
            custom_models: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdateProviderCustomModelsRequest {
    pub plugin_id: String,
    pub provider_id: String,
    #[deser(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProviderModelsSelectionRequest {
    pub plugin_id: String,
    pub provider_id: String,
    #[deser(default = default_selection_mode_all())]
    pub mode: String,
    #[deser(default)]
    pub enabled: Vec<String>,
    #[deser(default)]
    pub disabled: Vec<String>,
}

impl Default for UpdateProviderModelsSelectionRequest {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            provider_id: String::new(),
            mode: default_selection_mode_all(),
            enabled: Vec::new(),
            disabled: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelProviderOrigin {
    pub plugin: String,
    pub provider: String,
    #[deser(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InferenceModelItem {
    pub id: String,
    #[deser(default)]
    pub owned_by: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub zone: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub env: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub protocols: Vec<String>,
    #[deser(default)]
    pub translated: bool,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub providers: Vec<ModelProviderOrigin>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub reasoning_efforts: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub default_reasoning_effort: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub limit: Option<ProviderModelLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ModelPolicyDto {
    #[deser(skip_serializing_if = Option::is_none)]
    pub global_max_context_tokens: Option<u64>,
    #[deser(skip_serializing_if = BTreeMap::is_empty)]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    #[deser(skip_serializing_if = BTreeMap::is_empty)]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

pub fn canonical_agent_policy_key(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_hyphen = true;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() || ch == '_' || ch == '-' {
            if !prev_hyphen {
                slug.push('-');
                prev_hyphen = true;
            }
        } else {
            slug.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        }
    }
    let mut stem = slug.trim_end_matches('-');
    while let Some(rest) = stem
        .strip_prefix("agent-")
        .or_else(|| stem.strip_suffix("-agent"))
        .filter(|r| !r.is_empty())
    {
        stem = rest;
    }
    stem.to_string()
}

fn lookup_by_agent<'a, V>(map: &'a BTreeMap<String, V>, agent: Option<&str>) -> Option<&'a V> {
    if map.is_empty() {
        return None;
    }
    let raw = agent.map(str::trim).filter(|s| !s.is_empty())?;
    if let Some(v) = map.get(raw) {
        return Some(v);
    }
    let target = canonical_agent_policy_key(raw);
    if target.is_empty() {
        return None;
    }
    if let Some(v) = map.get(&target) {
        return Some(v);
    }
    map.iter()
        .find(|(k, _)| canonical_agent_policy_key(k) == target)
        .map(|(_, v)| v)
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    n.is_empty() || (h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n)))
}

fn normalize_agent_map<V: Clone>(
    src: &BTreeMap<String, V>,
    mut transform: impl FnMut(&V) -> Option<V>,
) -> BTreeMap<String, V> {
    let mut out = BTreeMap::new();
    for prefer_canonical in [false, true] {
        for (k, v) in src {
            let trimmed = k.trim();
            if trimmed.is_empty() {
                continue;
            }
            let canonical = canonical_agent_policy_key(trimmed);
            if canonical.is_empty() {
                continue;
            }
            let is_canonical = trimmed == canonical;
            if is_canonical != prefer_canonical {
                continue;
            }
            if let Some(val) = transform(v) {
                out.insert(canonical, val);
            }
        }
    }
    out
}

impl ModelPolicyDto {
    pub fn is_empty(&self) -> bool {
        self.global_max_context_tokens.is_none()
            && self.per_agent_max_context_tokens.is_empty()
            && self.per_agent_reasoning_effort.is_empty()
    }

    pub fn normalized(&self) -> Self {
        let global_max_context_tokens = self.global_max_context_tokens.filter(|&v| v > 0);
        let per_agent_max_context_tokens =
            normalize_agent_map(&self.per_agent_max_context_tokens, |&v| {
                (v > 0).then_some(v)
            });
        let per_agent_reasoning_effort =
            normalize_agent_map(&self.per_agent_reasoning_effort, |v| {
                let val = v.trim().to_ascii_lowercase();
                (!val.is_empty()).then_some(val)
            });
        Self {
            global_max_context_tokens,
            per_agent_max_context_tokens,
            per_agent_reasoning_effort,
        }
    }

    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(&cap) = lookup_by_agent(&self.per_agent_max_context_tokens, agent)
            && cap > 0
        {
            return Some(cap);
        }
        self.global_max_context_tokens.filter(|&v| v > 0)
    }

    pub fn cap_context(&self, agent: Option<&str>, native: Option<u64>) -> Option<u64> {
        let native = native?;
        match self.effective_context_cap(agent) {
            Some(cap) => Some(native.min(cap)),
            None => Some(native),
        }
    }

    pub fn reasoning_effort_for_agent(&self, agent: Option<&str>) -> Option<&str> {
        lookup_by_agent(&self.per_agent_reasoning_effort, agent)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ProviderModelsResponse {
    pub ttl_secs: u64,
    pub updated_at: u64,
    pub providers: Vec<ProviderModelsEntry>,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub routes_added: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(default)]
pub struct RefreshProviderModelsRequest {
    #[deser(skip_serializing_if = Option::is_none)]
    pub plugin_id: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub provider_id: Option<String>,
    #[deser(default = default_true())]
    pub sync_routes: bool,
}

impl Default for RefreshProviderModelsRequest {
    fn default() -> Self {
        Self {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
        }
    }
}

fn fill_opt<T: Clone>(dst: &mut Option<T>, src: &Option<T>) {
    if dst.is_none() {
        *dst = src.clone();
    }
}

fn opt_str(obj: &zenpie_abi::json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[deser(default)]
pub struct ModelPricingTier {
    #[deser(skip_serializing_if = Option::is_none)]
    pub input: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub output: Option<f64>,
    #[deser(
        alias = "cached_input",
        alias = "input_cache_read",
        skip_serializing_if = Option::is_none
    )]
    pub cache_read: Option<f64>,
    #[deser(alias = "input_cache_write", skip_serializing_if = Option::is_none)]
    pub cache_write: Option<f64>,
    #[deser(
        alias = "input_cache_write_1h",
        skip_serializing_if = Option::is_none
    )]
    pub cache_write_1h: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub reasoning: Option<f64>,
}

impl ModelPricingTier {
    pub fn is_empty(&self) -> bool {
        [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
            self.reasoning,
        ]
        .iter()
        .all(Option::is_none)
    }

    pub fn sanitized(&self) -> Self {
        Self {
            input: sanitize_rate(self.input),
            output: sanitize_rate(self.output),
            cache_read: sanitize_rate(self.cache_read),
            cache_write: sanitize_rate(self.cache_write),
            cache_write_1h: sanitize_rate(self.cache_write_1h),
            reasoning: sanitize_rate(self.reasoning),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[deser(default)]
pub struct ModelPricing {
    #[deser(skip_serializing_if = Option::is_none)]
    pub input: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub output: Option<f64>,
    #[deser(
        alias = "cached_input",
        alias = "input_cache_read",
        skip_serializing_if = Option::is_none
    )]
    pub cache_read: Option<f64>,
    #[deser(alias = "input_cache_write", skip_serializing_if = Option::is_none)]
    pub cache_write: Option<f64>,
    #[deser(
        alias = "input_cache_write_1h",
        skip_serializing_if = Option::is_none
    )]
    pub cache_write_1h: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub reasoning: Option<f64>,
    #[deser(alias = "context_over_200k", skip_serializing_if = Option::is_none)]
    pub over_200k: Option<Box<ModelPricingTier>>,
    #[deser(alias = "context_over_272k", skip_serializing_if = Option::is_none)]
    pub over_272k: Option<Box<ModelPricingTier>>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub currency: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub source: Option<String>,
}

fn sanitize_rate(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x >= 0.0)
}

fn parse_rate_value(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => sanitize_rate(n.as_f64()),
        Value::String(s) => sanitize_rate(s.trim().parse::<f64>().ok()),
        _ => None,
    }
}

fn parse_tier_json(v: &Value) -> Option<ModelPricingTier> {
    let obj = v.as_object()?;
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| obj.get(*k).and_then(parse_rate_value))
    };
    let tier = ModelPricingTier {
        input: pick(&["input", "prompt", "input_per_1m"]),
        output: pick(&["output", "completion", "output_per_1m"]),
        cache_read: pick(&[
            "cache_read",
            "cached_input",
            "input_cache_read",
            "cache_read_per_1m",
        ]),
        cache_write: pick(&["cache_write", "input_cache_write", "cache_write_per_1m"]),
        cache_write_1h: pick(&[
            "cache_write_1h",
            "input_cache_write_1h",
            "cache_write_1h_per_1m",
        ]),
        reasoning: pick(&["reasoning", "reasoning_per_1m"]),
    };
    (!tier.is_empty()).then_some(tier)
}

fn merge_opt_tier(
    dst: &mut Option<Box<ModelPricingTier>>,
    fallback: &Option<Box<ModelPricingTier>>,
) {
    let Some(fb) = fallback.as_deref() else {
        return;
    };
    match dst.as_deref_mut() {
        Some(t) => {
            fill_opt(&mut t.input, &fb.input);
            fill_opt(&mut t.output, &fb.output);
            fill_opt(&mut t.cache_read, &fb.cache_read);
            fill_opt(&mut t.cache_write, &fb.cache_write);
            fill_opt(&mut t.cache_write_1h, &fb.cache_write_1h);
            fill_opt(&mut t.reasoning, &fb.reasoning);
        }
        None => *dst = Some(Box::new(fb.clone())),
    }
}

fn sanitize_opt_tier(t: &Option<Box<ModelPricingTier>>) -> Option<Box<ModelPricingTier>> {
    t.as_deref()
        .map(ModelPricingTier::sanitized)
        .filter(|t| !t.is_empty())
        .map(Box::new)
}

impl ModelPricing {
    pub fn is_empty(&self) -> bool {
        [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
            self.reasoning,
        ]
        .iter()
        .all(Option::is_none)
            && self
                .over_200k
                .as_deref()
                .is_none_or(ModelPricingTier::is_empty)
            && self
                .over_272k
                .as_deref()
                .is_none_or(ModelPricingTier::is_empty)
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let base = parse_tier_json(v).unwrap_or_default();
        let parse_over = |k1, k2| {
            obj.get(k1)
                .or_else(|| obj.get(k2))
                .and_then(parse_tier_json)
                .map(Box::new)
        };
        let pricing = Self {
            input: base.input,
            output: base.output,
            cache_read: base.cache_read,
            cache_write: base.cache_write,
            cache_write_1h: base.cache_write_1h,
            reasoning: base.reasoning,
            over_200k: parse_over("over_200k", "context_over_200k"),
            over_272k: parse_over("over_272k", "context_over_272k"),
            currency: opt_str(obj, "currency"),
            source: opt_str(obj, "source"),
        };
        (!pricing.is_empty()).then_some(pricing)
    }

    pub fn merge_fallback(&mut self, fallback: &Self) {
        fill_opt(&mut self.input, &fallback.input);
        fill_opt(&mut self.output, &fallback.output);
        fill_opt(&mut self.cache_read, &fallback.cache_read);
        fill_opt(&mut self.cache_write, &fallback.cache_write);
        fill_opt(&mut self.cache_write_1h, &fallback.cache_write_1h);
        fill_opt(&mut self.reasoning, &fallback.reasoning);
        merge_opt_tier(&mut self.over_200k, &fallback.over_200k);
        merge_opt_tier(&mut self.over_272k, &fallback.over_272k);
        fill_opt(&mut self.currency, &fallback.currency);
        fill_opt(&mut self.source, &fallback.source);
    }

    pub fn with_source(mut self, source: &str) -> Self {
        self.source = Some(source.to_string());
        self
    }

    pub fn sanitized(&self) -> Self {
        Self {
            input: sanitize_rate(self.input),
            output: sanitize_rate(self.output),
            cache_read: sanitize_rate(self.cache_read),
            cache_write: sanitize_rate(self.cache_write),
            cache_write_1h: sanitize_rate(self.cache_write_1h),
            reasoning: sanitize_rate(self.reasoning),
            over_200k: sanitize_opt_tier(&self.over_200k),
            over_272k: sanitize_opt_tier(&self.over_272k),
            currency: self.currency.clone(),
            source: self.source.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageCostInput<'a> {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub reasoning_tokens: u64,
    pub billing_mode: crate::BillingMode,
    pub provider_multiplier: f64,
    pub service_tier: Option<&'a str>,
    pub model_id: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[deser(default)]
pub struct UsageCostBreakdown {
    pub billed_usd: f64,
    pub list_usd: f64,
    pub input_usd: f64,
    pub output_usd: f64,
    pub cache_read_usd: f64,
    pub cache_write_usd: f64,
    pub cache_write_1h_usd: f64,
    pub reasoning_usd: f64,
    pub cache_saved_usd: f64,
    pub billing_mode: crate::BillingMode,
    #[deser(skip_serializing_if = Option::is_none)]
    pub pricing_source: Option<String>,
    pub has_pricing: bool,
}

fn service_tier_multiplier(tier: Option<&str>) -> f64 {
    match tier
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "priority" | "fast" => 2.0,
        "ultrafast" => 3.0,
        "flex" | "batch" => 0.5,
        _ => 1.0,
    }
}

pub fn calculate_usage_cost(
    pricing: Option<&ModelPricing>,
    input: UsageCostInput<'_>,
) -> UsageCostBreakdown {
    let mut out = UsageCostBreakdown {
        billing_mode: input.billing_mode,
        ..UsageCostBreakdown::default()
    };
    if input.billing_mode == crate::BillingMode::Local {
        return out;
    }
    let Some(pricing) = pricing.filter(|p| !p.is_empty()) else {
        return out;
    };
    out.has_pricing = true;
    out.pricing_source = pricing.source.clone();

    let total_cache_write = input.cache_write_tokens.max(input.cache_write_1h_tokens);
    let cache_sum = input.cache_read_tokens.saturating_add(total_cache_write);
    let prompt_tokens = input.input_tokens.max(cache_sum);
    let tier = if prompt_tokens > 272_000 {
        pricing
            .over_272k
            .as_deref()
            .or(pricing.over_200k.as_deref())
    } else if prompt_tokens > 200_000 {
        pricing.over_200k.as_deref()
    } else {
        None
    };

    let rate = |f: fn(&ModelPricingTier) -> Option<f64>, base: Option<f64>| {
        sanitize_rate(tier.and_then(f)).or_else(|| sanitize_rate(base))
    };
    let r_in = rate(|t| t.input, pricing.input).unwrap_or(0.0);
    let r_out = rate(|t| t.output, pricing.output).unwrap_or(0.0);
    let r_cache_r = rate(|t| t.cache_read, pricing.cache_read).unwrap_or(r_in);
    let r_cache_w = rate(|t| t.cache_write, pricing.cache_write).unwrap_or(r_in);
    let r_cache_w_1h = rate(|t| t.cache_write_1h, pricing.cache_write_1h).unwrap_or_else(|| {
        if input
            .model_id
            .is_some_and(|m| m.to_ascii_lowercase().contains("claude-"))
        {
            r_in * 2.0
        } else {
            r_cache_w
        }
    });
    let r_reason = rate(|t| t.reasoning, pricing.reasoning).unwrap_or(r_out);

    let cache_write_1h = input.cache_write_1h_tokens.min(total_cache_write);
    let cache_write_5m = total_cache_write.saturating_sub(cache_write_1h);
    let uncached_input = input.input_tokens.saturating_sub(cache_sum);
    let reasoning = input.reasoning_tokens.min(input.output_tokens);
    let visible_output = input.output_tokens.saturating_sub(reasoning);

    let prov_mult = if input.provider_multiplier.is_finite() && input.provider_multiplier > 0.0 {
        input.provider_multiplier
    } else {
        1.0
    };
    let mult = prov_mult * service_tier_multiplier(input.service_tier);
    let scale = mult / 1_000_000.0;

    out.input_usd = (uncached_input as f64) * r_in * scale;
    out.output_usd = (visible_output as f64) * r_out * scale;
    out.cache_read_usd = (input.cache_read_tokens as f64) * r_cache_r * scale;
    out.cache_write_usd = (cache_write_5m as f64) * r_cache_w * scale;
    out.cache_write_1h_usd = (cache_write_1h as f64) * r_cache_w_1h * scale;
    out.reasoning_usd = (reasoning as f64) * r_reason * scale;
    out.cache_saved_usd = (input.cache_read_tokens as f64) * (r_in - r_cache_r).max(0.0) * scale;
    out.list_usd = out.input_usd
        + out.output_usd
        + out.cache_read_usd
        + out.cache_write_usd
        + out.cache_write_1h_usd
        + out.reasoning_usd;
    out.billed_usd = match input.billing_mode {
        crate::BillingMode::Payg => out.list_usd,
        crate::BillingMode::Subscription | crate::BillingMode::Free | crate::BillingMode::Local => {
            0.0
        }
    };
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NetworkZone;

    #[test]
    fn quota_models_serde_backward_compatible() {
        let legacy_entry = zenpie_abi::json::json!({
            "plugin_id": "provider-openai",
            "provider_id": "openai",
            "label": "OpenAI",
            "status": "ok",
            "latency_ms": 42,
            "fetched_at": 1700000000u64
        });
        let entry: ProviderQuotaEntry =
            zenpie_abi::json::from_value(legacy_entry).expect("deserialize legacy entry");
        assert_eq!(entry.plugin_id, "provider-openai");
        assert_eq!(entry.node_id, None);
        assert_eq!(entry.node_name, None);
        assert_eq!(entry.node_zone, None);
        let reserialized = zenpie_abi::json::to_value(&entry).expect("serialize entry");
        assert!(reserialized.get("node_id").is_none());
        assert!(reserialized.get("node_name").is_none());
        assert!(reserialized.get("node_zone").is_none());

        let legacy_resp = zenpie_abi::json::json!({
            "fetched_at": 1700000000u64,
            "entries": [reserialized]
        });
        let resp: ProviderQuotaResponse =
            zenpie_abi::json::from_value(legacy_resp).expect("deserialize legacy response");
        assert!(resp.remote_nodes.is_empty());
        let resp_val = zenpie_abi::json::to_value(&resp).expect("serialize response");
        assert!(resp_val.get("remote_nodes").is_none());

        let legacy_req = zenpie_abi::json::json!({
            "plugin_id": "provider-openai",
            "provider_id": "openai"
        });
        let req: RefreshProviderQuotaRequest =
            zenpie_abi::json::from_value(legacy_req).expect("deserialize legacy request");
        assert_eq!(req.node_id, None);
        let req_val = zenpie_abi::json::to_value(&req).expect("serialize request");
        assert!(req_val.get("node_id").is_none());
    }

    #[test]
    fn quota_models_serde_with_remote_fields() {
        let entry = ProviderQuotaEntry {
            plugin_id: "provider-claude".into(),
            provider_id: "anthropic".into(),
            label: "Anthropic".into(),
            status: ProviderQuotaStatus::Ok,
            fetched_at: 1700000100,
            node_id: Some("office-mac".into()),
            node_name: Some("Office Mac".into()),
            node_zone: Some(NetworkZone::Intranet),
            ..ProviderQuotaEntry::default()
        };
        let resp = ProviderQuotaResponse {
            fetched_at: 1700000100,
            entries: vec![entry],
            remote_nodes: vec![RemoteQuotaNodeStatus {
                node_id: "office-mac".into(),
                node_name: "Office Mac".into(),
                zone: NetworkZone::Intranet,
                reachable: true,
                fetched_at: 1700000100,
                error: None,
            }],
        };
        let val = zenpie_abi::json::to_value(&resp).expect("serialize response");
        assert_eq!(val["entries"][0]["node_id"], "office-mac");
        assert_eq!(val["entries"][0]["node_name"], "Office Mac");
        assert_eq!(val["entries"][0]["node_zone"], "intranet");
        assert_eq!(val["remote_nodes"][0]["node_id"], "office-mac");
        assert_eq!(val["remote_nodes"][0]["zone"], "intranet");
        assert_eq!(val["remote_nodes"][0]["reachable"], true);
        assert!(val["remote_nodes"][0].get("error").is_none());
        let roundtrip: ProviderQuotaResponse =
            zenpie_abi::json::from_value(val).expect("deserialize response");
        assert_eq!(roundtrip, resp);

        let req = RefreshProviderQuotaRequest {
            plugin_id: "provider-claude".into(),
            provider_id: "anthropic".into(),
            node_id: Some("office-mac".into()),
        };
        let req_val = zenpie_abi::json::to_value(&req).expect("serialize request");
        assert_eq!(req_val["node_id"], "office-mac");
        let req_rt: RefreshProviderQuotaRequest =
            zenpie_abi::json::from_value(req_val).expect("deserialize request");
        assert_eq!(req_rt, req);
    }
}
