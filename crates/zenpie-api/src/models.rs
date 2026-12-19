use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    if let Some(matched) = supported
        .iter()
        .find(|s| s.trim().eq_ignore_ascii_case(&norm))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "off"
        && let Some(matched) = supported
            .iter()
            .find(|s| s.trim().eq_ignore_ascii_case("none"))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "none"
        && let Some(matched) = supported
            .iter()
            .find(|s| s.trim().eq_ignore_ascii_case("off"))
    {
        return Some(matched.trim().to_string());
    }
    let want_rank = effort_rank(&norm)?;
    let wants_off = matches!(norm.as_str(), "off" | "none");
    let mut best: Option<(usize, usize, &str)> = None;
    for candidate in supported {
        let trimmed = candidate.trim();
        let cand_lower = trimmed.to_ascii_lowercase();
        if !wants_off && matches!(cand_lower.as_str(), "off" | "none") {
            continue;
        }
        let Some(rank) = effort_rank(&cand_lower) else {
            continue;
        };
        let dist = want_rank.abs_diff(rank);
        match best {
            None => best = Some((dist, rank, trimmed)),
            Some((best_dist, best_rank, _))
                if dist < best_dist || (dist == best_dist && rank > best_rank) =>
            {
                best = Some((dist, rank, trimmed));
            }
            _ => {}
        }
    }
    best.map(|(_, _, s)| s.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderQuotaStatus {
    Ok,
    Unconfigured,
    #[default]
    Unsupported,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaWindow {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_resets: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default)]
    pub aside: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaSnapshot {
    #[serde(
        default,
        alias = "provider_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_up: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonus: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<ProviderQuotaWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaEntry {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    #[serde(default)]
    pub status: ProviderQuotaStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<ProviderQuotaSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub latency_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProviderQuotaResponse {
    #[serde(default)]
    pub fetched_at: u64,
    #[serde(default)]
    pub entries: Vec<ProviderQuotaEntry>,
}

pub const PROVIDER_QUOTA_TTL_SECS: u64 = 5 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderModelFetchStatus {
    #[default]
    Ok,
    Unconfigured,
    Unsupported,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderModelLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
}

fn default_selection_mode_all() -> String {
    "all".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelItem {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_api: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_apis: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<ModelWebSearchCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

impl ProviderModelItem {
    pub fn output_modalities(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |raw: &str| {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        };
        if let Some(caps) = &self.capabilities {
            if let Some(arr) = caps.get("output_modalities").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push(s);
                    }
                }
            }
            match caps.get("output") {
                Some(Value::Array(arr)) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push(s);
                        }
                    }
                }
                Some(Value::Object(map)) => {
                    for (k, v) in map {
                        if v.as_bool() == Some(true) {
                            push(k);
                        }
                    }
                }
                _ => {}
            }
        }
        for api in self.supported_apis.iter().chain(self.protocols.iter()) {
            match api.trim().to_ascii_lowercase().as_str() {
                "images" | "image" => {
                    push("image");
                }
                "videos" | "video" => {
                    push("video");
                }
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
        self.is_media_only_model()
            || self.supports_output_modality("image")
            || self.supports_output_modality("video")
    }

    pub fn media_kinds(&self) -> Vec<&'static str> {
        let mut kinds = Vec::new();
        for (kind, alias) in [("image", "images"), ("video", "videos")] {
            let match_tag = |s: &str| {
                let low = s.trim().to_ascii_lowercase();
                low == kind || low == alias || low.contains(kind)
            };
            if self.supports_output_modality(kind)
                || self.protocols.iter().any(|p| match_tag(p))
                || self.supported_apis.iter().any(|a| match_tag(a))
            {
                kinds.push(kind);
            }
        }
        kinds
    }

    pub fn is_media_only_model(&self) -> bool {
        let mods = self.output_modalities();
        let has_media = mods.iter().any(|m| m == "image" || m == "video");
        let has_text = mods.iter().any(|m| m == "text");
        if has_media && !has_text {
            return true;
        }
        let is_media_tag = |s: &str| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "images" | "image" | "videos" | "video"
            )
        };
        if !self.protocols.is_empty() && self.protocols.iter().all(|p| is_media_tag(p)) {
            return true;
        }
        !self.supported_apis.is_empty() && self.supported_apis.iter().all(|a| is_media_tag(a))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModelsEntry {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub pool: String,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub status: ProviderModelFetchStatus,
    #[serde(default)]
    pub models: Vec<ProviderModelItem>,
    #[serde(default)]
    pub fetched_at: u64,
    #[serde(default)]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default = "default_selection_mode_all")]
    pub selection_mode: String,
    #[serde(default)]
    pub enabled_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateProviderModelsSelectionRequest {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default = "default_selection_mode_all")]
    pub mode: String,
    #[serde(default)]
    pub enabled: Vec<String>,
    #[serde(default)]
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
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct InferenceModelItem {
    pub id: String,
    #[serde(default)]
    pub owned_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub translated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ModelProviderOrigin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<ProviderModelLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelPolicyDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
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
    while slug.ends_with('-') {
        slug.pop();
    }
    let mut stem = slug.as_str();
    loop {
        if let Some(rest) = stem.strip_prefix("agent-")
            && !rest.is_empty()
        {
            stem = rest;
            continue;
        }
        if let Some(rest) = stem.strip_suffix("-agent")
            && !rest.is_empty()
        {
            stem = rest;
            continue;
        }
        break;
    }
    stem.to_string()
}

fn lookup_by_agent<'a, V>(map: &'a BTreeMap<String, V>, agent: Option<&str>) -> Option<&'a V> {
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
pub struct ProviderModelsResponse {
    #[serde(default)]
    pub ttl_secs: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub providers: Vec<ProviderModelsEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes_added: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshProviderModelsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default = "default_true")]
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
