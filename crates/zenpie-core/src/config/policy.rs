use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// 网关推理期联网搜索策略模式（`GatewayConfig::web_search_mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchMode {
    /// 优先使用原厂/模型原生搜索，不支持时自动由活跃 `Slot::Mcp` 插件模拟（默认）。
    #[default]
    Auto,
    /// 仅在原生支持时透传或转换搜索工具，绝不触发插件模拟。
    NativeOnly,
    /// 强制拦截原生搜索工具并统一由活跃 `Slot::Mcp` 插件模拟执行。
    Emulate,
    /// 关闭网关联网搜索处理。
    Off,
}

impl WebSearchMode {
    /// 稳定线上传输名（`auto` | `native_only` | `emulate` | `off`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NativeOnly => "native_only",
            Self::Emulate => "emulate",
            Self::Off => "off",
        }
    }

    /// 解析线上传输名。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "native_only" | "native" => Some(Self::NativeOnly),
            "emulate" => Some(Self::Emulate),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// 是否为默认值（`Auto`）。
    pub fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// Per-provider model visibility selection mode (`GatewayConfig::model_visibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSelectionMode {
    /// All discovered models are enabled unless listed in `disabled` (default).
    #[default]
    All,
    /// Only models explicitly listed in `enabled` are active.
    Allowlist,
}

impl ModelSelectionMode {
    /// Stable wire representation (`"all"` / `"allowlist"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Allowlist => "allowlist",
        }
    }

    /// Parse from wire string (`"all"` / `"allowlist"`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "allowlist" => Some(Self::Allowlist),
            _ => None,
        }
    }
}

/// Per-provider model enable/disable selection persisted in `gateway.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModelSelection {
    /// Selection strategy (`all` or `allowlist`).
    #[serde(default)]
    pub mode: ModelSelectionMode,
    /// Explicitly enabled model IDs (used in `allowlist` mode).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled: Vec<String>,
    /// Explicitly disabled model IDs (used in `all` mode).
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
    /// Whether this selection matches the default (all models enabled, no overrides).
    pub fn is_default(&self) -> bool {
        self.mode == ModelSelectionMode::All && self.enabled.is_empty() && self.disabled.is_empty()
    }

    /// Return a trimmed, deduplicated copy.
    pub fn normalized(&self) -> Self {
        Self {
            mode: self.mode,
            enabled: clean_unique_strings(&self.enabled),
            disabled: clean_unique_strings(&self.disabled),
        }
    }

    /// Evaluate whether `model_id` is enabled under this selection.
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

/// Canonical lookup key in [`super::GatewayConfig::model_visibility`] (`"{plugin_id}/{provider_id}"`).
pub fn model_visibility_key(plugin_id: &str, provider_id: &str) -> String {
    format!("{}/{}", plugin_id.trim(), provider_id.trim())
}

/// Global and per-agent model policy overrides (context window cap & default reasoning effort).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelPolicyConfig {
    /// Global maximum context window in tokens (e.g., `512000` for 512k). `None` means no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    /// Per-agent maximum context window overrides (`agent_id -> tokens`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    /// Per-agent default reasoning effort overrides (`agent_id -> effort`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

/// Canonicalize an agent identifier for policy lookup and deduplication:
/// trims whitespace, lowercases ASCII, folds spaces/underscores/hyphens into single `-`,
/// and strips leading `agent-` or trailing `-agent` affixes when a non-empty stem remains.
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
    // Pass 1: non-canonical alias keys; Pass 2: already-canonical keys win on collision.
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
    /// Whether no global or per-agent policy overrides are set.
    pub fn is_empty(&self) -> bool {
        self.global_max_context_tokens.is_none()
            && self.per_agent_max_context_tokens.is_empty()
            && self.per_agent_reasoning_effort.is_empty()
    }

    /// Return a normalized copy (dropping zero caps and empty keys/values, canonicalizing agent keys).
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

    /// Resolve effective context cap for an optional `agent`:
    /// per-agent override takes precedence over `global_max_context_tokens`.
    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(&cap) = lookup_by_agent(&self.per_agent_max_context_tokens, agent)
            && cap > 0
        {
            return Some(cap);
        }
        self.global_max_context_tokens.filter(|&v| v > 0)
    }

    /// Apply context cap to a model's native context limit: `min(native, cap)`.
    /// Never inflates smaller models or fabricates a limit when `native` is `None`.
    pub fn cap_context(&self, agent: Option<&str>, native: Option<u64>) -> Option<u64> {
        let native = native?;
        match self.effective_context_cap(agent) {
            Some(cap) => Some(native.min(cap)),
            None => Some(native),
        }
    }

    /// Configured default reasoning effort for an optional `agent`.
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

        // Exact match takes precedence over canonical fallback.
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

        // Non-canonical caller strings hit canonical stored key `"alpha"`.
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

        // Canonical caller strings hit legacy unnormalized stored keys without migration.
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
