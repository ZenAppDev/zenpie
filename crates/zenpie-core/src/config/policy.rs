use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchMode {
    #[default]
    Auto,
    NativeOnly,
    Emulate,
    Off,
}

impl WebSearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NativeOnly => "native_only",
            Self::Emulate => "emulate",
            Self::Off => "off",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "native_only" | "native" => Some(Self::NativeOnly),
            "emulate" => Some(Self::Emulate),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSelectionMode {
    #[default]
    All,
    Allowlist,
}

impl ModelSelectionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Allowlist => "allowlist",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "allowlist" => Some(Self::Allowlist),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModelSelection {
    #[serde(default)]
    pub mode: ModelSelectionMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled: Vec<String>,
}

fn clean_unique_strings(items: &[String]) -> Vec<String> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

impl ProviderModelSelection {
    pub fn is_default(&self) -> bool {
        self.mode == ModelSelectionMode::All && self.enabled.is_empty() && self.disabled.is_empty()
    }

    pub fn normalized(&self) -> Self {
        Self {
            mode: self.mode,
            enabled: clean_unique_strings(&self.enabled),
            disabled: clean_unique_strings(&self.disabled),
        }
    }

    pub fn is_model_enabled(&self, model_id: &str) -> bool {
        let id = model_id.trim();
        if id.is_empty() {
            return false;
        }
        match self.mode {
            ModelSelectionMode::All => !self.disabled.iter().any(|m| m == id),
            ModelSelectionMode::Allowlist => {
                self.enabled.iter().any(|m| m == id) && !self.disabled.iter().any(|m| m == id)
            }
        }
    }
}

pub fn model_visibility_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{}/{}", plugin_id.trim(), provider_id.trim())
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelPolicyConfig {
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

impl ModelPolicyConfig {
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
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_agent_policy_key_handles_affixes_separators_and_bare_stem() {
        assert_eq!(canonical_agent_policy_key("alpha"), "alpha");
        assert_eq!(canonical_agent_policy_key("Alpha"), "alpha");
        assert_eq!(canonical_agent_policy_key("Alpha Agent"), "alpha");
        assert_eq!(canonical_agent_policy_key("alpha-agent"), "alpha");
        assert_eq!(canonical_agent_policy_key("alpha_agent"), "alpha");
        assert_eq!(canonical_agent_policy_key("agent-alpha"), "alpha");
        assert_eq!(canonical_agent_policy_key("agent_alpha"), "alpha");
        assert_eq!(canonical_agent_policy_key("  Agent  Alpha Agent "), "alpha");
        assert_eq!(
            canonical_agent_policy_key("My_Custom Tool"),
            "my-custom-tool"
        );
        assert_eq!(canonical_agent_policy_key("agent"), "agent");
        assert_eq!(canonical_agent_policy_key("agent-agent"), "agent");
        assert_eq!(canonical_agent_policy_key("   "), "");
    }

    #[test]
    fn model_policy_lookup_matches_exact_canonical_and_legacy_keys() {
        let policy = ModelPolicyConfig {
            global_max_context_tokens: Some(524_288),
            per_agent_max_context_tokens: BTreeMap::from([
                ("alpha".into(), 200_000),
                ("Legacy Tool Agent".into(), 128_000),
                ("tool_exact".into(), 64_000),
                ("tool-exact".into(), 96_000),
            ]),
            per_agent_reasoning_effort: BTreeMap::from([
                ("alpha".into(), "max".into()),
                ("agent_beta".into(), "high".into()),
                ("tool_exact".into(), "low".into()),
                ("tool-exact".into(), "high".into()),
            ]),
        };

        assert_eq!(
            policy.effective_context_cap(Some("tool_exact")),
            Some(64_000)
        );
        assert_eq!(
            policy.reasoning_effort_for_agent(Some("tool_exact")),
            Some("low")
        );
        assert_eq!(
            policy.effective_context_cap(Some("tool-exact")),
            Some(96_000)
        );
        assert_eq!(
            policy.reasoning_effort_for_agent(Some("tool-exact")),
            Some("high")
        );

        for alias in [
            "Alpha",
            "Alpha Agent",
            "agent-alpha",
            "alpha_agent",
            "ALPHA-AGENT",
        ] {
            assert_eq!(policy.effective_context_cap(Some(alias)), Some(200_000));
            assert_eq!(policy.reasoning_effort_for_agent(Some(alias)), Some("max"));
        }

        assert_eq!(
            policy.effective_context_cap(Some("legacy-tool")),
            Some(128_000)
        );
        assert_eq!(
            policy.reasoning_effort_for_agent(Some("beta")),
            Some("high")
        );
        assert_eq!(
            policy.reasoning_effort_for_agent(Some("Beta Agent")),
            Some("high")
        );
    }

    #[test]
    fn model_policy_normalized_deduplicates_aliases_preferring_canonical_key() {
        let normalized = ModelPolicyConfig {
            global_max_context_tokens: Some(262_144),
            per_agent_max_context_tokens: BTreeMap::from([
                ("Alpha Agent".into(), 100_000),
                ("alpha".into(), 200_000),
                ("agent_beta".into(), 128_000),
            ]),
            per_agent_reasoning_effort: BTreeMap::from([
                ("agent-alpha".into(), "low".into()),
                ("alpha".into(), "HIGH".into()),
                ("Beta Agent".into(), "medium".into()),
            ]),
        }
        .normalized();

        assert_eq!(
            normalized.per_agent_max_context_tokens,
            BTreeMap::from([("alpha".into(), 200_000), ("beta".into(), 128_000)])
        );
        assert_eq!(
            normalized.per_agent_reasoning_effort,
            BTreeMap::from([
                ("alpha".into(), "high".into()),
                ("beta".into(), "medium".into())
            ])
        );
    }
}
