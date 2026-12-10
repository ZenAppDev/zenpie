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
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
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
    /// Global maximum context window in tokens (e.g., `524288` for 512k). `None` means no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_max_context_tokens: Option<u64>,
    /// Per-agent maximum context window overrides (`agent_id -> tokens`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_max_context_tokens: BTreeMap<String, u64>,
    /// Per-agent default reasoning effort overrides (`agent_id -> effort`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_agent_reasoning_effort: BTreeMap<String, String>,
}

impl ModelPolicyConfig {
    /// Whether no global or per-agent policy overrides are set.
    pub fn is_empty(&self) -> bool {
        self.global_max_context_tokens.is_none()
            && self.per_agent_max_context_tokens.is_empty()
            && self.per_agent_reasoning_effort.is_empty()
    }

    /// Return a normalized copy (dropping zero caps and empty keys/values).
    pub fn normalized(&self) -> Self {
        let global_max_context_tokens = self.global_max_context_tokens.filter(|&v| v > 0);
        let per_agent_max_context_tokens = self
            .per_agent_max_context_tokens
            .iter()
            .filter_map(|(k, &v)| {
                let key = k.trim();
                (!key.is_empty() && v > 0).then(|| (key.to_string(), v))
            })
            .collect();
        let per_agent_reasoning_effort = self
            .per_agent_reasoning_effort
            .iter()
            .filter_map(|(k, v)| {
                let key = k.trim();
                let val = v.trim().to_ascii_lowercase();
                (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val))
            })
            .collect();
        Self {
            global_max_context_tokens,
            per_agent_max_context_tokens,
            per_agent_reasoning_effort,
        }
    }

    /// Resolve effective context cap for an optional `agent`:
    /// per-agent override takes precedence over `global_max_context_tokens`.
    pub fn effective_context_cap(&self, agent: Option<&str>) -> Option<u64> {
        if let Some(a) = agent.map(str::trim).filter(|s| !s.is_empty())
            && let Some(&cap) = self.per_agent_max_context_tokens.get(a)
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
        let a = agent.map(str::trim).filter(|s| !s.is_empty())?;
        self.per_agent_reasoning_effort
            .get(a)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    }
}
