//! Live AI Tools page (`AI 工具`): Google Workspace stacked 52px tool rows, unambiguous
//! model + provider attribution, real plugin-driven thinking effort selector, effective
//! context cap hints, smooth 520px diff & rollback drawer, and global `AGENTS.md` rules.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};

use gpui_kit::base::Disableable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{InferenceModelItem, ModelPolicyDto, PoolStatus, ProviderModelsResponse};

use super::components::{
    bounded_scroll_box, c, diff_line_row, dot, empty_state_card, hairline_h, mono, page_header_bar,
    scroll_column, section_divider, text, tonal_section, weight,
};
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::state::{LiveMatrix, format_bytes, unified_diff_lines};
use super::*;
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, available_agent_models_with_keypools,
    highest_supported_effort, is_provider_entry_configured, reconcile_effort_for_model,
    resolve_effective_agent_effort,
};
use crate::plugins::PluginHost;
use crate::session::{Command, LiveAgentRow};

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

const AGENTS_MD_TEMPLATE: &str = "\
# Global Agent Instructions

- Prefer concise, verifiable edits and run relevant local tests before finishing.
- Keep secrets, API keys, and tokens out of source code, logs, and commits.
- Preserve unrelated local changes in the workspace.
";

/// Unified context window presets shared with `ui/models.rs` for 1-click inline switching.
const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 131_072),
    ("200K", 200_000),
    ("256K", 262_144),
    ("512K", 524_288),
    ("1M", 1_048_576),
];

#[derive(Default)]
struct AgentsUiState {
    show_inactive: bool,
    expanded_agent: Option<String>,
    effort_picker_agent: Option<String>,
    context_picker_agent: Option<String>,
    context_resync_hint_agent: Option<String>,
}

static AGENTS_UI_STATE: LazyLock<Mutex<AgentsUiState>> =
    LazyLock::new(|| Mutex::new(AgentsUiState::default()));

fn with_agents_ui<R>(f: impl FnOnce(&mut AgentsUiState) -> R) -> R {
    let mut guard = AGENTS_UI_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

fn strip_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") {
            return "";
        }
        let suffix_len = " adapter".len();
        if s.len() >= suffix_len
            && s.is_char_boundary(s.len() - suffix_len)
            && s[s.len() - suffix_len..].eq_ignore_ascii_case(" adapter")
        {
            s = s[..s.len() - suffix_len].trim_end();
            continue;
        }
        break;
    }
    s
}

fn canonical_agent_id(plugin_id: &str) -> String {
    plugin_id
        .strip_prefix("agent-")
        .unwrap_or(plugin_id)
        .to_string()
}

fn friendly_tool_name(plugin_id: &str, fallback_name: &str) -> String {
    match plugin_id.trim().to_ascii_lowercase().as_str() {
        "agent-claude" => return "Claude Code".to_string(),
        "agent-codex" => return "Codex".to_string(),
        "agent-opencode" => return "OpenCode".to_string(),
        "agent-zed" => return "Zed".to_string(),
        "agent-pi" => return "Pi".to_string(),
        "agent-dsh" => return "DSH".to_string(),
        _ => {}
    }
    let cleaned = strip_adapter_suffix(fallback_name);
    if cleaned.is_empty() {
        strip_adapter_suffix(&canonical_agent_id(plugin_id)).to_string()
    } else {
        cleaned.to_string()
    }
}

/// Split installed agent plugins into `(detected_active_rows, undetected_or_disabled_rows)`
/// without ever treating an uninstalled CLI tool as present on this machine.
fn partition_installed_agent_rows(
    rows: &[LiveAgentRow],
) -> (Vec<&LiveAgentRow>, Vec<&LiveAgentRow>) {
    let detected = rows.iter().filter(|r| r.active && r.detected).collect();
    let other = rows.iter().filter(|r| !r.active || !r.detected).collect();
    (detected, other)
}

/// Format token counts compactly (`524288 -> 512K`, `200000 -> 200K`, `1048576 -> 1M`).
fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Format plugin-reported thinking effort token using canonical English levels (`low`/`medium`/`high`/`xhigh`/`max`).
fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "off" => "off".into(),
        "none" => {
            if has_both_off_and_none {
                "none".into()
            } else {
                "off".into()
            }
        }
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

/// Fixed column geometry shared by every row in the detected AI Tools list so tool names,
/// model selector pills, thinking-effort pills, context pills, and trailing actions align vertically.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AgentRowColumns {
    name_w: f32,
    model_w: f32,
    effort_w: f32,
    context_w: f32,
    show_effort_col: bool,
    row_gap: f32,
}

impl AgentRowColumns {
    const NORMAL_NAME_W: f32 = 118.0;
    const NORMAL_MODEL_W: f32 = 204.0;
    const NORMAL_EFFORT_W: f32 = 154.0;
    const NORMAL_CONTEXT_W: f32 = 114.0;
    const COMPACT_NAME_W: f32 = 100.0;
    const COMPACT_MODEL_W: f32 = 154.0;
    const COMPACT_EFFORT_W: f32 = 140.0;
    const COMPACT_CONTEXT_W: f32 = 104.0;

    fn compute(drawer_open: bool, any_row_has_effort: bool) -> Self {
        if drawer_open {
            Self {
                name_w: Self::COMPACT_NAME_W,
                model_w: Self::COMPACT_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::COMPACT_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::COMPACT_CONTEXT_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        } else {
            Self {
                name_w: Self::NORMAL_NAME_W,
                model_w: Self::NORMAL_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::NORMAL_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::NORMAL_CONTEXT_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        }
    }

    #[cfg(test)]
    fn model_col_x(self) -> f32 {
        self.name_w + self.row_gap
    }

    #[cfg(test)]
    fn effort_col_x(self) -> f32 {
        self.name_w + self.row_gap + self.model_w + self.row_gap
    }

    #[cfg(test)]
    fn context_col_x(self) -> f32 {
        if self.show_effort_col {
            self.effort_col_x() + self.effort_w + self.row_gap
        } else {
            self.model_col_x() + self.model_w + self.row_gap
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelPickerEntry {
    /// Selectable model ID (`claude-sonnet-4` or unambiguous `{provider_id}/{model_id}`).
    id: String,
    /// Display model name without redundant provider prefix when qualified.
    display_model: String,
    /// Primary provider ID for filtering (e.g., `anthropic`, `zenmux-builder`).
    provider_id: String,
    /// Human-readable provider origin label (e.g., `Anthropic`, `ZenMux Builder`).
    provider_label: String,
    /// Native context window before policy capping.
    native_context: Option<u64>,
    /// Effective context window after applying `model_policy.cap_context(...)`.
    effective_context: Option<u64>,
    /// Whether `effective_context < native_context`.
    context_capped: bool,
    /// Exact plugin-reported thinking effort levels (empty for non-reasoning models).
    reasoning_efforts: Vec<String>,
}

impl ModelPickerEntry {
    fn inline_label(&self) -> String {
        if self.provider_label.is_empty() {
            self.display_model.clone()
        } else {
            format!("{} · {}", self.display_model, self.provider_label)
        }
    }

    /// Whether a saved model ID (bare or `{provider_id}/{display_model}`) refers to this entry.
    fn matches_model_id(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.id == trimmed
            || (!self.provider_id.is_empty()
                && format!("{}/{}", self.provider_id, self.display_model) == trimmed)
    }
}

/// Build rich model picker entries from `detailed_models` + `provider_models`, ensuring ONLY
/// enabled models from configured providers appear, carrying clear provider attribution, capped
/// context limits, exact `reasoning_efforts`, and deduplicated IDs (using `{provider_id}/{model_id}`
/// ONLY when 2+ configured providers expose the same model).
#[cfg_attr(not(test), allow(dead_code))]
fn build_model_picker_entries(
    detailed_models: &[InferenceModelItem],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    agent_id: &str,
) -> Vec<ModelPickerEntry> {
    build_model_picker_entries_with_keypools(
        detailed_models,
        provider_models,
        router_settings,
        model_policy,
        agent_id,
        None,
    )
}

fn build_model_picker_entries_with_keypools(
    detailed_models: &[InferenceModelItem],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    agent_id: &str,
    keypools: Option<&[PoolStatus]>,
) -> Vec<ModelPickerEntry> {
    let passthrough_ids = crate::agent_sync::collect_known_pure_passthrough_ids(
        Some(router_settings),
        Some(provider_models),
    );
    let has_catalog = !provider_models.providers.is_empty();
    let mut configured_provider_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut configured_provider_entries: BTreeMap<String, &zenpie_api::ProviderModelsEntry> =
        BTreeMap::new();
    let mut known_providers: BTreeSet<String> = BTreeSet::new();
    let mut known_model_enabled: BTreeMap<String, bool> = BTreeMap::new();
    let mut bare_provider_count: BTreeMap<String, usize> = BTreeMap::new();
    let mut pm_by_pair: BTreeMap<(String, String), (String, &zenpie_api::ProviderModelItem)> =
        BTreeMap::new();
    let mut pm_by_bare: BTreeMap<String, Vec<(String, String, &zenpie_api::ProviderModelItem)>> =
        BTreeMap::new();

    for prov in &provider_models.providers {
        known_providers.insert(prov.provider_id.clone());
        let configured = is_provider_entry_configured(prov, keypools);
        let lbl = if prov.label.trim().is_empty() {
            prov.provider_id.clone()
        } else {
            prov.label.clone()
        };
        if configured {
            configured_provider_labels.insert(prov.provider_id.clone(), lbl.clone());
            configured_provider_entries.insert(prov.provider_id.clone(), prov);
        }
        for m in &prov.models {
            let mid = m.id.trim().to_string();
            if mid.is_empty() {
                continue;
            }
            let active = configured
                && m.enabled
                && !crate::agent_sync::provider_item_is_pure_passthrough(prov, m);
            let slot = known_model_enabled.entry(mid.clone()).or_insert(false);
            if active {
                *slot = true;
            }
            if !active {
                continue;
            }
            *bare_provider_count.entry(mid.clone()).or_insert(0) += 1;
            pm_by_pair.insert((prov.provider_id.clone(), mid.clone()), (lbl.clone(), m));
            pm_by_bare
                .entry(mid)
                .or_default()
                .push((prov.provider_id.clone(), lbl.clone(), m));
        }
    }

    let origin_is_active = |provider_id: &str, model_id: &str| -> bool {
        if !has_catalog {
            return true;
        }
        let Some(prov) = configured_provider_entries.get(provider_id) else {
            return false;
        };
        if let Some(item) = prov.models.iter().find(|m| m.id.trim() == model_id) {
            return item.enabled
                && !crate::agent_sync::provider_item_is_pure_passthrough(prov, item);
        }
        !prov.selection_mode.eq_ignore_ascii_case("allowlist")
            && !crate::agent_sync::is_pure_passthrough_protocols(&prov.protocols)
    };

    let mut entries = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_provider_models: BTreeSet<(String, String)> = BTreeSet::new();

    let make_ctx = |native: Option<u64>| -> (Option<u64>, bool) {
        let eff = model_policy.cap_context(Some(agent_id), native);
        let capped = matches!((native, eff), (Some(n), Some(e)) if e < n);
        (eff, capped)
    };

    for item in detailed_models {
        let raw_id = item.id.trim().to_string();
        if raw_id.is_empty()
            || crate::agent_sync::is_inference_model_pure_passthrough(item, &passthrough_ids)
        {
            continue;
        }

        // Federated peer models are always surfaced cleanly under their peer badge.
        if let Some(peer) = item.owned_by.strip_prefix("peer:") {
            if !seen_ids.insert(raw_id.clone()) {
                continue;
            }
            let display_model = raw_id
                .strip_prefix(&format!("{peer}/"))
                .filter(|r| !r.is_empty())
                .unwrap_or(&raw_id)
                .to_string();
            let native_ctx = item.limit.as_ref().and_then(|l| l.context);
            let (effective_context, context_capped) = make_ctx(native_ctx);
            entries.push(ModelPickerEntry {
                id: raw_id,
                display_model,
                provider_id: item.owned_by.clone(),
                provider_label: format!("设备 {peer}"),
                native_context: native_ctx,
                effective_context,
                context_capped,
                reasoning_efforts: item.reasoning_efforts.clone(),
            });
            continue;
        }

        let mut is_multi_provider = false;
        let (provider_id, provider_label, display_model) = if !item.providers.is_empty() {
            let active_origins: Vec<&zenpie_api::ModelProviderOrigin> = item
                .providers
                .iter()
                .filter(|o| {
                    let bare = raw_id
                        .strip_prefix(&format!("{}/", o.provider))
                        .filter(|r| !r.is_empty())
                        .unwrap_or(&raw_id);
                    origin_is_active(&o.provider, bare)
                })
                .collect();
            if active_origins.is_empty() {
                continue;
            }
            is_multi_provider = active_origins.len() > 1;
            let pid = active_origins[0].provider.clone();
            let labels: Vec<String> = active_origins
                .iter()
                .map(|o| {
                    if o.label.trim().is_empty() {
                        configured_provider_labels
                            .get(&o.provider)
                            .cloned()
                            .unwrap_or_else(|| o.provider.clone())
                    } else {
                        o.label.clone()
                    }
                })
                .collect();
            let disp = raw_id
                .strip_prefix(&format!("{pid}/"))
                .filter(|r| !r.is_empty())
                .unwrap_or(&raw_id)
                .to_string();
            (pid, labels.join(" → "), disp)
        } else if let Some(matches) = pm_by_bare.get(&raw_id)
            && let Some((pid, lbl, _)) = matches.first()
        {
            // Match exact model IDs first (including aggregator IDs like `anthropic/claude-sonnet-4`
            // owned by `zenmux-builder`) before checking `{provider_id}/{model_id}` prefixes.
            (pid.clone(), lbl.clone(), raw_id.clone())
        } else if let Some((prefix, rest)) = raw_id.split_once('/')
            && let Some((lbl, _)) = pm_by_pair.get(&(prefix.to_string(), rest.to_string()))
        {
            (prefix.to_string(), lbl.clone(), rest.to_string())
        } else if has_catalog && known_model_enabled.get(&raw_id) == Some(&false) {
            continue;
        } else if has_catalog
            && let Some((prefix, rest)) = raw_id.split_once('/')
            && known_providers.contains(prefix)
            && !origin_is_active(prefix, rest)
        {
            continue;
        } else if !item.owned_by.trim().is_empty()
            && item.owned_by != "zenpie"
            && (!has_catalog || configured_provider_labels.contains_key(&item.owned_by))
        {
            let lbl = configured_provider_labels
                .get(&item.owned_by)
                .cloned()
                .unwrap_or_else(|| item.owned_by.clone());
            (item.owned_by.clone(), lbl, raw_id.clone())
        } else {
            if has_catalog {
                // Skip orphaned local models that do not match any configured enabled provider.
                continue;
            }
            (String::new(), String::new(), raw_id.clone())
        };

        let collided = bare_provider_count
            .get(&display_model)
            .copied()
            .unwrap_or(0)
            > 1;

        let effective_id = if !is_multi_provider && !provider_id.is_empty() {
            let key = (provider_id.clone(), display_model.clone());
            if !seen_provider_models.insert(key) {
                continue;
            }
            if collided {
                format!("{provider_id}/{display_model}")
            } else {
                raw_id.clone()
            }
        } else {
            raw_id.clone()
        };

        if !seen_ids.insert(effective_id.clone()) {
            continue;
        }

        let exact_pm = pm_by_pair.get(&(provider_id.clone(), display_model.clone()));
        let mut native_ctx = exact_pm
            .and_then(|(_, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
            .or_else(|| {
                if exact_pm.is_none() {
                    pm_by_bare
                        .get(&display_model)
                        .and_then(|matches| matches.first())
                        .and_then(|(_, _, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
                } else {
                    None
                }
            })
            .or_else(|| item.limit.as_ref().and_then(|l| l.context));
        let mut efforts = item.reasoning_efforts.clone();
        if let Some((_, pm_item)) = exact_pm {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = pm_item.reasoning_efforts.clone();
            }
        } else if (native_ctx.is_none() || efforts.is_empty())
            && let Some(matches) = pm_by_bare.get(&display_model)
            && let Some((_, _, pm_item)) = matches.first()
        {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = pm_item.reasoning_efforts.clone();
            }
        }

        let (effective_context, context_capped) = make_ctx(native_ctx);
        entries.push(ModelPickerEntry {
            id: effective_id,
            display_model,
            provider_id,
            provider_label,
            native_context: native_ctx,
            effective_context,
            context_capped,
            reasoning_efforts: efforts,
        });
    }

    // Supplement with enabled models from configured providers not yet represented above
    // (using `{provider_id}/{model_id}` ONLY when 2+ configured providers expose the same bare model
    // or when the bare name is already owned by another route).
    for prov in &provider_models.providers {
        if !is_provider_entry_configured(prov, keypools) {
            continue;
        }
        let lbl = if prov.label.trim().is_empty() {
            prov.provider_id.clone()
        } else {
            prov.label.clone()
        };
        for m in &prov.models {
            if !m.enabled
                || m.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(prov, m)
            {
                continue;
            }
            let bare = m.id.trim().to_string();
            let pair_key = (prov.provider_id.clone(), bare.clone());
            if seen_provider_models.contains(&pair_key) {
                continue;
            }
            let collided = bare_provider_count.get(&bare).copied().unwrap_or(0) > 1;
            let qualified = format!("{}/{bare}", prov.provider_id);
            let candidate_id = if collided || seen_ids.contains(&bare) {
                qualified
            } else {
                bare.clone()
            };
            if seen_ids.insert(candidate_id.clone()) {
                seen_provider_models.insert(pair_key);
                let native_ctx = m.limit.as_ref().and_then(|l| l.context);
                let (effective_context, context_capped) = make_ctx(native_ctx);
                entries.push(ModelPickerEntry {
                    id: candidate_id,
                    display_model: bare,
                    provider_id: prov.provider_id.clone(),
                    provider_label: lbl.clone(),
                    native_context: native_ctx,
                    effective_context,
                    context_capped,
                    reasoning_efforts: m.reasoning_efforts.clone(),
                });
            }
        }
    }

    // Include any active custom router routes or peer aliases not already listed (strictly filtered
    // by enabled state and configured providers; never fabricates vendor chips from `/` prefixes).
    let (_, fallback_ids) =
        available_agent_models_with_keypools(router_settings, provider_models, keypools);
    for id in fallback_ids {
        let already_represented = seen_ids.contains(&id)
            || entries
                .iter()
                .any(|e| e.matches_model_id(&id) || e.display_model == id);
        if already_represented {
            continue;
        }
        if seen_ids.insert(id.clone()) {
            let (provider_id, provider_label, display_model) = if let Some((prefix, rest)) =
                id.split_once('/')
                && let Some(lbl) = configured_provider_labels.get(prefix)
            {
                (prefix.to_string(), lbl.clone(), rest.to_string())
            } else {
                (String::new(), "自定义路由".into(), id.clone())
            };
            entries.push(ModelPickerEntry {
                id,
                display_model,
                provider_id,
                provider_label,
                native_context: None,
                effective_context: None,
                context_capped: false,
                reasoning_efforts: Vec::new(),
            });
        }
    }

    entries
}

/// Resolve a tool's active model metadata (provider origin + real plugin `reasoning_efforts`).
fn resolve_model_entry<'a>(
    model_id: &str,
    entries: &'a [ModelPickerEntry],
) -> Option<&'a ModelPickerEntry> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    entries
        .iter()
        .find(|e| e.id == trimmed)
        .or_else(|| entries.iter().find(|e| e.matches_model_id(trimmed)))
        .or_else(|| entries.iter().find(|e| e.display_model == trimmed))
}

/// Compute updated `(AgentSyncPolicy, ModelPolicyDto)` when switching an agent's default model.
///
/// Reconciles `reasoning_effort` against the target model's real `reasoning_efforts`:
/// - Non-reasoning model (`reasoning_efforts.is_empty()`): clears effort to `None`.
/// - Reasoning model supporting the prior effort: preserves the matched level.
/// - Reasoning model when prior effort is unset or unsupported: adapts to the model's highest
///   supported effort level.
fn apply_agent_model_choice(
    plugin_id: &str,
    current_policy: &AgentSyncPolicy,
    current_model_policy: &ModelPolicyDto,
    gateway_default: Option<&str>,
    entries: &[ModelPickerEntry],
    choice: Option<String>,
) -> (AgentSyncPolicy, ModelPolicyDto) {
    let mut next_policy = current_policy.clone();
    next_policy.default_model = choice
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let agent_id = canonical_agent_id(plugin_id);
    let effective_model = next_policy
        .default_model
        .as_deref()
        .or_else(|| gateway_default.map(str::trim).filter(|s| !s.is_empty()));
    let target_efforts: &[String] = effective_model
        .and_then(|mid| resolve_model_entry(mid, entries))
        .map(|entry| entry.reasoning_efforts.as_slice())
        .unwrap_or(&[]);

    let prior_effort = current_policy
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| current_model_policy.reasoning_effort_for_agent(Some(&agent_id)));

    let reconciled = reconcile_effort_for_model(prior_effort, target_efforts);
    next_policy.reasoning_effort = reconciled.clone();

    let mut next_mp = current_model_policy.clone();
    match reconciled {
        Some(val) => {
            next_mp.per_agent_reasoning_effort.insert(agent_id, val);
        }
        None => {
            next_mp.per_agent_reasoning_effort.remove(&agent_id);
        }
    }
    (next_policy, next_mp)
}

impl ShellView {
    /// Live `AI 工具` page: compact Google Workspace stacked 52px tool rows, optional collapsible
    /// disabled-tools section, clean `AGENTS.md` global rules underneath, and 520px
    /// `animate_sheet_enter` diff & rollback drawer.
    pub(super) fn live_agents(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let remote_scoped = matches!(&self.scope, InstanceScope::Node(id) if id != "local");

        let header = page_header_bar(
            p,
            "AI 工具",
            Some("统一同步各编程工具的模型、思考强度、工具集与全局规则，每次改动都会先预览并自动备份".into()),
            Some(
                Button::new("agents-redetect")
                    .label("重新检测")
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RedetectAgents);
                            live.message = Some("正在重新检测本机 AI 工具…".into());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            ),
        );

        let (gateway_default_model, _) = available_agent_models_with_keypools(
            &live.router_settings,
            &live.provider_models,
            Some(live.keypools.as_slice()),
        );
        let drawer_open = live.agent_preview.is_some();

        let (detected_rows, inactive_rows) = partition_installed_agent_rows(&live.agent_rows);

        if let Some(target_pid) = live.pending_focus_agent.clone() {
            let in_inactive = inactive_rows.iter().any(|r| r.plugin_id == target_pid);
            with_agents_ui(|s| {
                s.expanded_agent = Some(target_pid.clone());
                s.effort_picker_agent = None;
                s.context_picker_agent = None;
                if in_inactive {
                    s.show_inactive = true;
                }
            });
            let shell = cx.entity();
            cx.defer(move |cx| {
                shell.update(cx, |this, cx| {
                    if let Some(live) = &mut this.live {
                        live.pending_focus_agent = None;
                    }
                    cx.notify();
                });
            });
        }
        if live.pending_open_agents_md {
            let shell = cx.entity();
            cx.defer(move |cx| {
                let should_open = shell.update(cx, |this, _| {
                    this.live
                        .as_mut()
                        .map(|live| std::mem::take(&mut live.pending_open_agents_md))
                        .unwrap_or(false)
                });
                if should_open && let Some(win) = cx.active_window() {
                    let params = {
                        let s = shell.read(cx);
                        s.live.as_ref().map(|live| {
                            let rules = &live.global_rules;
                            let path_display = if rules.path.as_os_str().is_empty() {
                                "~/.zenpie/config/AGENTS.md".to_string()
                            } else {
                                rules.path.display().to_string()
                            };
                            (
                                live.tx.clone(),
                                path_display,
                                rules.content.clone(),
                                s.reduce_motion(),
                            )
                        })
                    };
                    if let Some((tx, path_display, content, reduce_motion)) = params {
                        let _ = win.update(cx, |_, window, cx| {
                            open_agents_md_sheet(
                                window,
                                cx,
                                tx,
                                path_display,
                                content,
                                reduce_motion,
                            );
                        });
                    }
                }
            });
        }

        let (
            show_inactive,
            expanded_agent,
            effort_picker_agent,
            context_picker_agent,
            context_resync_hint_agent,
        ) = with_agents_ui(|s| {
            (
                s.show_inactive,
                s.expanded_agent.clone(),
                s.effort_picker_agent.clone(),
                s.context_picker_agent.clone(),
                s.context_resync_hint_agent.clone(),
            )
        });

        let mut list = scroll_column("live-agents-scroll").gap(px(16.));

        if remote_scoped {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(12.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(15.))
                            .text_color(c(p.warn)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "当前正在查看其他设备，本机 AI 工具配置同步仅在本机视图下生效。",
                    )),
            );
        }

        // ------------------------------------------------------------ Detected AI Tools (52px stacked list)
        if detected_rows.is_empty() {
            let (empty_title, empty_desc) = if inactive_rows.is_empty() {
                (
                    "还没有已检测到的 AI 工具",
                    "前往插件市场安装所需 AI 工具接入插件，即可一键同步配置。",
                )
            } else {
                (
                    "本机暂未检测到已启用的 AI 工具",
                    "已安装的接入插件未在本机找到对应程序或处于停用状态；安装后可点击右上角「重新检测」。",
                )
            };
            list = list.child(empty_state_card(
                p,
                IconName::Bot,
                empty_title,
                empty_desc,
                Some(
                    Button::new("agents-go-plugins")
                        .label("前往插件市场")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins_tab(PluginTab::Catalog, cx);
                        }))
                        .into_any_element(),
                ),
            ));
        } else {
            let row_entries: Vec<Vec<ModelPickerEntry>> = detected_rows
                .iter()
                .map(|row| {
                    let agent_id = canonical_agent_id(&row.plugin_id);
                    build_model_picker_entries_with_keypools(
                        &live.detailed_models,
                        &live.provider_models,
                        &live.router_settings,
                        &live.model_policy,
                        &agent_id,
                        Some(live.keypools.as_slice()),
                    )
                })
                .collect();
            let any_row_has_effort =
                detected_rows
                    .iter()
                    .zip(row_entries.iter())
                    .any(|(row, entries)| {
                        let eff = row
                            .policy
                            .default_model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or(gateway_default_model.as_deref());
                        eff.and_then(|mid| resolve_model_entry(mid, entries))
                            .is_some_and(|e| !e.reasoning_efforts.is_empty())
                    });
            let cols = AgentRowColumns::compute(drawer_open, any_row_has_effort);

            let mut tools_section = tonal_section(p).flex_shrink_0().overflow_hidden();
            for (idx, (row, entries)) in detected_rows.iter().zip(row_entries).enumerate() {
                if idx > 0 {
                    tools_section = tools_section.child(hairline_h(p));
                }
                let is_expanded = expanded_agent.as_deref() == Some(row.plugin_id.as_str());
                let is_effort_open = effort_picker_agent.as_deref() == Some(row.plugin_id.as_str());
                let is_context_open =
                    context_picker_agent.as_deref() == Some(row.plugin_id.as_str());
                let is_resync_hint =
                    context_resync_hint_agent.as_deref() == Some(row.plugin_id.as_str());
                tools_section = tools_section.child(self.agent_stacked_row(
                    live,
                    row,
                    entries,
                    cols,
                    gateway_default_model.as_deref(),
                    is_expanded,
                    is_effort_open,
                    is_context_open,
                    is_resync_hint,
                    cx,
                ));
            }
            list = list.child(tools_section);
        }

        // ------------------------------------------------------------ Collapsible 未检测到或已停用
        if !inactive_rows.is_empty() {
            let hover_bg = state_layer_hover(p, false);
            let mut folded = tonal_section(p).flex_shrink_0().overflow_hidden().child(
                div()
                    .id("agents-toggle-inactive")
                    .h(px(46.))
                    .px(px(18.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(if show_inactive {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(14.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("未检测到或已停用（{}）", inactive_rows.len()),
                            )),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_tertiary(),
                        if show_inactive { "收起" } else { "展开" },
                    ))
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        with_agents_ui(|s| s.show_inactive = !s.show_inactive);
                        cx.notify();
                    })),
            );

            if show_inactive {
                for row in inactive_rows {
                    let pid = row.plugin_id.clone();
                    let display = friendly_tool_name(&row.plugin_id, &row.name);
                    let status_badge = match (row.detected, row.active) {
                        (false, true) => "本机未安装",
                        (false, false) => "本机未安装 · 已停用",
                        (true, false) => "已停用",
                        (true, true) => "已启用",
                    };
                    let trailing: AnyElement = if !row.active {
                        Button::new(SharedString::from(format!("agent-enable-{pid}")))
                            .label("启用")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SetPluginEnabled {
                                        id: pid.clone(),
                                        host: PluginHost::Local,
                                        enabled: true,
                                    });
                                    live.message = Some("正在启用工具接入…".into());
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    } else {
                        text(
                            type_scale::SUB,
                            p.text_tertiary(),
                            "安装该工具后点击「重新检测」",
                        )
                        .into_any_element()
                    };
                    folded = folded.child(hairline_h(p)).child(
                        div()
                            .h(px(52.))
                            .px(px(18.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(dot(p, Status::Idle))
                                    .child(text(type_scale::BODY, p.text_primary, display))
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded_full()
                                            .bg(c(p.surface_container_high()))
                                            .child(text(
                                                type_scale::SUB,
                                                p.text_secondary,
                                                status_badge,
                                            )),
                                    ),
                            )
                            .child(trailing),
                    );
                }
            }

            list = list.child(folded);
        }

        // ------------------------------------------------------------ Global Rules (AGENTS.md) underneath
        list = list
            .child(section_divider(p))
            .child(self.global_rules_section(live, cx));

        let main = self
            .padded()
            .flex_1()
            .min_w_0()
            .gap(px(16.))
            .child(header)
            .child(list);

        let drawer = live
            .agent_preview
            .as_ref()
            .map(|(pid, preview)| self.agent_preview_drawer(live, pid, preview, cx));

        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(drawer, |wrap, d| wrap.child(d))
            .into_any_element()
    }

    /// Compact 52px Google Workspace row for a detected AI tool, with aligned fixed-width model
    /// & thinking-effort columns and expandable sync mode / dimension settings.
    #[allow(clippy::too_many_arguments)]
    fn agent_stacked_row(
        &self,
        live: &LiveMatrix,
        row: &LiveAgentRow,
        entries: Vec<ModelPickerEntry>,
        cols: AgentRowColumns,
        gateway_default_model: Option<&str>,
        is_expanded: bool,
        is_effort_open: bool,
        is_context_open: bool,
        is_resync_hint: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let pid = row.plugin_id.clone();
        let agent_id = canonical_agent_id(&pid);
        let display_name = friendly_tool_name(&pid, &row.name);
        let policy = row.policy.clone();
        let mode = policy.mode;

        let pinned_model = policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let effective_model_id = pinned_model.or(gateway_default_model);
        let resolved_model = effective_model_id.and_then(|mid| resolve_model_entry(mid, &entries));

        let model_pill_text = match (pinned_model, resolved_model, effective_model_id) {
            (Some(_), Some(entry), _) => entry.inline_label(),
            (None, Some(entry), _) => format!("默认 · {}", entry.inline_label()),
            (Some(raw), None, _) => raw.to_string(),
            (None, None, Some(raw)) => format!("默认 · {raw}"),
            (None, None, None) => "选择模型".to_string(),
        };

        // Exact plugin-reported thinking effort levels for the active model (empty -> hide completely!).
        let reasoning_efforts: Vec<String> = resolved_model
            .map(|e| e.reasoning_efforts.clone())
            .unwrap_or_default();
        let has_both_off_none = reasoning_efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case("off"))
            && reasoning_efforts
                .iter()
                .any(|e| e.eq_ignore_ascii_case("none"));
        let gateway_effort = live
            .model_policy
            .reasoning_effort_for_agent(Some(&agent_id));
        let explicit_effort: Option<String> = [policy.reasoning_effort.as_deref(), gateway_effort]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            .find_map(|cur| {
                reasoning_efforts
                    .iter()
                    .find(|e| e.trim().eq_ignore_ascii_case(cur))
                    .map(|m| m.trim().to_string())
            });
        let effective_effort = resolve_effective_agent_effort(
            policy.reasoning_effort.as_deref(),
            gateway_effort,
            &reasoning_efforts,
        );

        let explicit_context_cap = live
            .model_policy
            .per_agent_max_context_tokens
            .get(&agent_id)
            .copied();
        let global_context_cap = live.model_policy.global_max_context_tokens;

        let synced = row.last_snapshot.is_some()
            || row.private_state.has_managed_rules
            || !row.private_state.managed_skill_names.is_empty();
        let status_dot =
            if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
                Status::Warn
            } else if synced {
                Status::Ok
            } else {
                Status::Idle
            };

        // Clickable Model Picker trigger
        let tx_model = live.tx.clone();
        let pid_model = pid.clone();
        let name_model = display_name.clone();
        let pol_model = policy.clone();
        let mp_model = live.model_policy.clone();
        let gw_model = gateway_default_model.map(ToString::to_string);
        let entries_sheet = entries.clone();
        let reduce_motion = self.reduce_motion();

        let model_pill = div()
            .id(SharedString::from(format!("agent-pick-model-{pid}")))
            .w(px(cols.model_w))
            .flex_none()
            .h(px(30.))
            .px(px(12.))
            .rounded_full()
            .bg(c(p.surface_container_high()))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                text(type_scale::SUB, p.text_primary, model_pill_text)
                    .flex_1()
                    .min_w_0()
                    .font_weight(weight(500))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .child(
                div().flex_none().flex().items_center().child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(12.))
                        .text_color(c(p.text_secondary)),
                ),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                open_agent_model_sheet(
                    window,
                    cx,
                    tx_model.clone(),
                    pid_model.clone(),
                    name_model.clone(),
                    pol_model.clone(),
                    mp_model.clone(),
                    gw_model.clone(),
                    entries_sheet.clone(),
                    reduce_motion,
                );
            }));

        // Optional Thinking Effort tonal pill (strictly hidden when reasoning_efforts is empty!)
        let effort_pill = (!reasoning_efforts.is_empty()).then(|| {
            let pid_eff = pid.clone();
            let eff_label = match effective_effort.as_deref() {
                Some(lv) => format!("思考强度: {}", effort_display_label(lv, has_both_off_none)),
                None => "思考强度: 默认".to_string(),
            };
            let active_eff = is_effort_open || explicit_effort.is_some();
            div()
                .id(SharedString::from(format!("agent-effort-pill-{pid}")))
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .rounded_full()
                .bg(if active_eff {
                    c(p.primary_container())
                } else {
                    c(p.surface_container_high())
                })
                .hover(move |d| d.bg(state_layer_hover(p, active_eff)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.))
                .child(
                    text(
                        type_scale::SUB,
                        if active_eff {
                            p.on_primary_container()
                        } else {
                            p.text_primary
                        },
                        eff_label,
                    )
                    .flex_1()
                    .min_w_0()
                    .font_weight(weight(500))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                )
                .child(
                    div().flex_none().flex().items_center().child(
                        Icon::new(IconName::ChevronDown).size(px(12.)).text_color(c(
                            if active_eff {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                        )),
                    ),
                )
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    with_agents_ui(|s| {
                        s.context_picker_agent = None;
                        if s.effort_picker_agent.as_deref() == Some(pid_eff.as_str()) {
                            s.effort_picker_agent = None;
                        } else {
                            s.effort_picker_agent = Some(pid_eff.clone());
                        }
                    });
                    cx.notify();
                }))
        });

        let effort_col = cols.show_effort_col.then(|| {
            let mut slot = div().w(px(cols.effort_w)).flex_none().flex().items_center();
            if let Some(pill) = effort_pill {
                slot = slot.child(pill);
            }
            slot
        });

        // Always-visible 1-click Context Window Cap pill (mutually exclusive inline strip with Effort).
        let pid_ctx = pid.clone();
        let active_ctx = is_context_open || explicit_context_cap.is_some();
        let ctx_label = match (explicit_context_cap, global_context_cap) {
            (Some(cap), _) => format!("上下文: {}", format_context_tokens(cap)),
            (None, Some(gcap)) => format!("上下文: {}", format_context_tokens(gcap)),
            (None, None) => "上下文: 默认".to_string(),
        };
        let context_col = div()
            .w(px(cols.context_w))
            .flex_none()
            .flex()
            .items_center()
            .child(
                div()
                    .id(SharedString::from(format!("agent-context-pill-{pid}")))
                    .w_full()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(if active_ctx {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, active_ctx)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.))
                    .child(
                        text(
                            type_scale::SUB,
                            if active_ctx {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            ctx_label,
                        )
                        .font_features(TABULAR_NUMS.clone())
                        .flex_1()
                        .min_w_0()
                        .font_weight(weight(500))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(div().flex_none().flex().items_center().child(
                        Icon::new(IconName::ChevronDown).size(px(12.)).text_color(c(
                            if active_ctx {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                        )),
                    ))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        with_agents_ui(|s| {
                            s.effort_picker_agent = None;
                            if s.context_picker_agent.as_deref() == Some(pid_ctx.as_str()) {
                                s.context_picker_agent = None;
                            } else {
                                s.context_picker_agent = Some(pid_ctx.clone());
                            }
                        });
                        cx.notify();
                    })),
            );

        // Primary action button (`一键同步` / `查看改动预览`)
        let pid_plan = pid.clone();
        let pol_plan = policy.clone();
        let sync_btn = match mode {
            AgentOwnershipMode::Private => {
                Button::new(SharedString::from(format!("agent-unsync-{pid}")))
                    .label("查看改动预览")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentUnsync {
                                plugin_id: pid_plan.clone(),
                            });
                            live.message = Some("正在生成改动预览…".into());
                        }
                        cx.notify();
                    }))
            }
            AgentOwnershipMode::Merge => {
                Button::new(SharedString::from(format!("agent-sync-{pid}")))
                    .label(if synced {
                        "查看改动预览"
                    } else {
                        "一键同步"
                    })
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentSync {
                                plugin_id: pid_plan.clone(),
                                policy: pol_plan.clone(),
                            });
                            live.message = Some("正在生成改动预览…".into());
                        }
                        cx.notify();
                    }))
            }
            AgentOwnershipMode::FullTakeover => {
                Button::new(SharedString::from(format!("agent-sync-{pid}")))
                    .label("查看改动预览")
                    .danger()
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentSync {
                                plugin_id: pid_plan.clone(),
                                policy: pol_plan.clone(),
                            });
                            live.message = Some("正在生成改动预览…".into());
                        }
                        cx.notify();
                    }))
            }
        };

        let pid_expand = pid.clone();
        let expand_btn = div()
            .id(SharedString::from(format!("agent-expand-{pid}")))
            .size(px(30.))
            .rounded_full()
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(if is_expanded {
                    IconName::ChevronDown
                } else {
                    IconName::Settings2
                })
                .size(px(14.))
                .text_color(c(if is_expanded {
                    p.primary()
                } else {
                    p.text_secondary
                })),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                with_agents_ui(|s| {
                    if s.expanded_agent.as_deref() == Some(pid_expand.as_str()) {
                        s.expanded_agent = None;
                    } else {
                        s.expanded_agent = Some(pid_expand.clone());
                    }
                });
                cx.notify();
            }));

        // Main compact 52px columnar row: Name | Model Pill | Effort Slot | Context Slot | Spacer | Trailing Actions
        let top_row = div()
            .min_h(px(52.))
            .px(px(18.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(cols.row_gap))
            .child(
                div()
                    .w(px(cols.name_w))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dot(p, status_dot))
                    .child(
                        text(type_scale::BODY, p.text_primary, display_name.clone())
                            .flex_1()
                            .min_w_0()
                            .font_weight(weight(600))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(model_pill)
            .when_some(effort_col, |d, col| d.child(col))
            .child(context_col)
            .child(div().flex_1().min_w_0())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(sync_btn)
                    .child(expand_btn),
            );

        let mut container = div().flex().flex_col().child(top_row);

        // Discrete Thinking Effort selector strip (opens cleanly when clicking `思考强度` pill)
        if is_effort_open && !reasoning_efforts.is_empty() {
            let mut choices = div().flex().flex_wrap().items_center().gap(px(6.));
            let is_default = explicit_effort.is_none();
            let default_chip_label = match highest_supported_effort(&reasoning_efforts) {
                Some(top) => format!("默认 ({})", effort_display_label(top, has_both_off_none)),
                None => "默认".to_string(),
            };
            let pid_def = pid.clone();
            let aid_def = agent_id.clone();
            let pol_def = policy.clone();
            let mp_def = live.model_policy.clone();

            choices = choices.child(
                div()
                    .id(SharedString::from(format!("agent-eff-opt-{pid}-default")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if is_default {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, is_default)))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if is_default {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            default_chip_label,
                        )
                        .font_weight(weight(if is_default { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_agent_reasoning_effort(
                            &pid_def, &aid_def, &pol_def, &mp_def, None, cx,
                        );
                        with_agents_ui(|s| s.effort_picker_agent = None);
                    })),
            );

            for (idx, level) in reasoning_efforts.iter().enumerate() {
                let selected = explicit_effort
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(level));
                let pid_lv = pid.clone();
                let aid_lv = agent_id.clone();
                let pol_lv = policy.clone();
                let mp_lv = live.model_policy.clone();
                let lv_val = level.clone();
                let lv_label = effort_display_label(level, has_both_off_none);

                choices = choices.child(
                    div()
                        .id(SharedString::from(format!("agent-eff-opt-{pid}-{idx}")))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if selected {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(state_layer_hover(p, selected)))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                lv_label,
                            )
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_agent_reasoning_effort(
                                &pid_lv,
                                &aid_lv,
                                &pol_lv,
                                &mp_lv,
                                Some(lv_val.clone()),
                                cx,
                            );
                            with_agents_ui(|s| s.effort_picker_agent = None);
                        })),
                );
            }

            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(10.))
                    .bg(
                        c(p.surface_container_high()).opacity(if p.is_translucent() {
                            0.65
                        } else {
                            0.55
                        }),
                    )
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "选择思考强度"))
                            .child(choices),
                    )
                    .child(
                        Button::new(SharedString::from(format!("agent-eff-close-{pid}")))
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|_, _, _, cx| {
                                with_agents_ui(|s| s.effort_picker_agent = None);
                                cx.notify();
                            })),
                    ),
            );
        }

        // Single-row inline Context Window Cap selector strip (1-click immediate save, zero scrollbars).
        if is_context_open {
            let mut choices = div().flex().flex_wrap().items_center().gap(px(6.));
            let is_follow_global = explicit_context_cap.is_none();
            let follow_label = match global_context_cap {
                Some(g) => format!("跟随全局 ({})", format_context_tokens(g)),
                None => "跟随全局 (不限)".to_string(),
            };
            let pid_def = pid.clone();
            let aid_def = agent_id.clone();
            let name_def = display_name.clone();
            let mp_def = live.model_policy.clone();

            choices = choices.child(
                div()
                    .id(SharedString::from(format!("agent-ctx-opt-{pid}-default")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if is_follow_global {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, is_follow_global)))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if is_follow_global {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            follow_label,
                        )
                        .font_features(TABULAR_NUMS.clone())
                        .font_weight(weight(if is_follow_global { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_agent_context_cap(
                            &pid_def, &aid_def, &name_def, &mp_def, None, synced, cx,
                        );
                        with_agents_ui(|s| s.context_picker_agent = None);
                    })),
            );

            for (idx, &(preset_label, tokens)) in AGENT_CONTEXT_PRESETS.iter().enumerate() {
                let selected = explicit_context_cap == Some(tokens);
                let pid_p = pid.clone();
                let aid_p = agent_id.clone();
                let name_p = display_name.clone();
                let mp_p = live.model_policy.clone();

                choices = choices.child(
                    div()
                        .id(SharedString::from(format!("agent-ctx-opt-{pid}-{idx}")))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if selected {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(state_layer_hover(p, selected)))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                preset_label,
                            )
                            .font_features(TABULAR_NUMS.clone())
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_agent_context_cap(
                                &pid_p,
                                &aid_p,
                                &name_p,
                                &mp_p,
                                Some(tokens),
                                synced,
                                cx,
                            );
                            with_agents_ui(|s| s.context_picker_agent = None);
                        })),
                );
            }

            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(10.))
                    .bg(
                        c(p.surface_container_high()).opacity(if p.is_translucent() {
                            0.65
                        } else {
                            0.55
                        }),
                    )
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "切换上下文上限"))
                            .child(choices),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-global-policy-{pid}"
                                )))
                                .label("全局策略 →")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        with_agents_ui(|s| s.context_picker_agent = None);
                                        super::models::select_routing_section(
                                            super::models::RoutingSection::ModelPolicy,
                                            cx,
                                        );
                                        this.goto(PageId::Routing);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                Button::new(SharedString::from(format!("agent-ctx-close-{pid}")))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        with_agents_ui(|s| s.context_picker_agent = None);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else if is_resync_hint && !is_effort_open && synced {
            let pid_resync = pid.clone();
            let pol_resync = policy.clone();
            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(8.))
                    .bg(c(p.primary_container()).opacity(if p.is_dark() { 0.25 } else { 0.45 }))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(text(
                        type_scale::SUB,
                        p.on_primary_container(),
                        format!(
                            "已更新 {display_name} 上下文上限；如外部工具配置文件记录了上下文长度，可一键预览同步。"
                        ),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-resync-{pid}"
                                )))
                                .label("预览同步")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    with_agents_ui(|s| s.context_resync_hint_agent = None);
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::PlanAgentSync {
                                            plugin_id: pid_resync.clone(),
                                            policy: pol_resync.clone(),
                                        });
                                        live.message = Some("正在生成改动预览…".into());
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-resync-dismiss-{pid}"
                                )))
                                .icon(IconName::Close)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    with_agents_ui(|s| s.context_resync_hint_agent = None);
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }

        // Expandable inline sync settings (no nested bordered boxes!)
        if is_expanded {
            let mode_idx = match mode {
                AgentOwnershipMode::Private => 0,
                AgentOwnershipMode::Merge => 1,
                AgentOwnershipMode::FullTakeover => 2,
            };
            let has_global_rules_target = row.rules_support.global_path.is_some();
            let pid_mode = pid.clone();
            let pol_mode = policy.clone();
            let mode_selector = self.segmented(
                &format!("agent-mode-{pid}"),
                &[
                    "仅保留本地".to_string(),
                    "合并同步".to_string(),
                    "完全接管".to_string(),
                ],
                mode_idx,
                move |this, idx, _, cx| {
                    let next_mode = match idx {
                        0 => AgentOwnershipMode::Private,
                        2 => AgentOwnershipMode::FullTakeover,
                        _ => AgentOwnershipMode::Merge,
                    };
                    let mut next = pol_mode.clone();
                    next.mode = next_mode;
                    this.apply_agent_policy(&pid_mode, next, cx);
                },
                cx,
            );

            let ps = &row.private_state;
            let mut local_notes = Vec::new();
            if has_global_rules_target {
                if ps.has_private_rules && ps.has_managed_rules {
                    local_notes.push("规则：本地与同步共存".to_string());
                } else if ps.has_private_rules {
                    local_notes.push("规则：含本地手写内容".to_string());
                } else if ps.has_managed_rules {
                    local_notes.push("规则：已由 ZenPie 同步".to_string());
                }
            }
            if !ps.private_mcp_names.is_empty() {
                local_notes.push(format!("本地 MCP：{} 个", ps.private_mcp_names.len()));
            }
            if !ps.private_skill_names.is_empty() || !ps.managed_skill_names.is_empty() {
                local_notes.push(format!(
                    "技能：已同步 {} · 本地 {}",
                    ps.managed_skill_names.len(),
                    ps.private_skill_names.len()
                ));
            }
            if let Some(s) = &row.last_snapshot {
                local_notes.push(format!("最近备份：{s}"));
            }
            if row.plugin_id == "agent-zed" {
                local_notes.push("同步时自动写入系统钥匙串，重启 Zed 生效".to_string());
            }
            if !row.version.trim().is_empty() {
                local_notes.push(format!("适配组件 v{}", row.version));
            }

            let pid_rb = pid.clone();
            let snap = row.last_snapshot.clone();

            let mut detail_block = div()
                .px(px(18.))
                .py(px(14.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(text(type_scale::SUB, p.text_secondary, "同步方式"))
                                .child(mode_selector),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            match mode {
                                AgentOwnershipMode::Private => {
                                    "不修改本地配置；若此前同步过，可通过改动预览干净移除"
                                }
                                AgentOwnershipMode::Merge => {
                                    "保留你原有的手写规则、私有 MCP 和技能，仅增量合并同步"
                                }
                                AgentOwnershipMode::FullTakeover => {
                                    "由 ZenPie 统一管理所选配置，应用前会展示全部改动并自动备份"
                                }
                            },
                        )),
                );

            if mode == AgentOwnershipMode::FullTakeover && ps.has_any_private() {
                detail_block = detail_block.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(14.))
                                .text_color(c(p.warn)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.warn,
                            "检测到本地原有配置，使用完全接管后将先在预览中标出变动并自动备份，随时可还原。",
                        )),
                );
            }

            if mode != AgentOwnershipMode::Private {
                let pid_m = pid.clone();
                let pol_m = policy.clone();
                let pid_mcp = pid.clone();
                let pol_mcp = policy.clone();
                let pid_sk = pid.clone();
                let pol_sk = policy.clone();
                let pid_ru = pid.clone();
                let pol_ru = policy.clone();

                detail_block = detail_block.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(16.))
                        .child(text(type_scale::SUB, p.text_secondary, "同步内容"))
                        .child(
                            Checkbox::new(SharedString::from(format!("agent-dim-models-{pid}")))
                                .label("模型配置")
                                .checked(policy.sync_models)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let mut next = pol_m.clone();
                                    next.sync_models = *checked;
                                    this.apply_agent_policy(&pid_m, next, cx);
                                })),
                        )
                        .child(
                            Checkbox::new(SharedString::from(format!("agent-dim-mcp-{pid}")))
                                .label("MCP 工具")
                                .checked(policy.sync_mcp)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let mut next = pol_mcp.clone();
                                    next.sync_mcp = *checked;
                                    this.apply_agent_policy(&pid_mcp, next, cx);
                                })),
                        )
                        .child(
                            Checkbox::new(SharedString::from(format!("agent-dim-skills-{pid}")))
                                .label("技能库")
                                .checked(policy.sync_skills)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let mut next = pol_sk.clone();
                                    next.sync_skills = *checked;
                                    this.apply_agent_policy(&pid_sk, next, cx);
                                })),
                        )
                        .child(
                            Checkbox::new(SharedString::from(format!("agent-dim-rules-{pid}")))
                                .label(if has_global_rules_target {
                                    "全局规则"
                                } else {
                                    "全局规则（仅支持项目级）"
                                })
                                .checked(has_global_rules_target && policy.sync_rules)
                                .disabled(!has_global_rules_target)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if !has_global_rules_target {
                                        return;
                                    }
                                    let mut next = pol_ru.clone();
                                    next.sync_rules = *checked;
                                    this.apply_agent_policy(&pid_ru, next, cx);
                                })),
                        ),
                );
            }

            let notes_text = if local_notes.is_empty() {
                "尚未检测到本地配置文件，首次同步时会自动创建。".to_string()
            } else {
                local_notes.join(" · ")
            };

            detail_block = detail_block.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(type_scale::SUB, p.text_tertiary(), notes_text))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-routing-link-{pid}"
                                )))
                                .label("全局上下文策略")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        super::models::select_routing_section(
                                            super::models::RoutingSection::ModelPolicy,
                                            cx,
                                        );
                                        this.goto(PageId::Routing);
                                        cx.notify();
                                    },
                                )),
                            )
                            .when_some(snap, |d, snap_id| {
                                d.child(
                                    Button::new(SharedString::from(format!(
                                        "agent-rb-{}",
                                        row.plugin_id
                                    )))
                                    .label("还原上次备份")
                                    .icon(IconName::Undo2)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RollbackAgentSync {
                                                plugin_id: pid_rb.clone(),
                                                snapshot: snap_id.clone(),
                                            });
                                        }
                                        cx.notify();
                                    })),
                                )
                            }),
                    ),
            );

            container = container.child(detail_block);
        }

        container
    }

    /// Clean `全局规则 (AGENTS.md)` tonal section directly underneath the AI tools list.
    fn global_rules_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let rules = &live.global_rules;
        let has_content = rules.exists && !rules.content.trim().is_empty();
        let path_display = if rules.path.as_os_str().is_empty() {
            "~/.zenpie/config/AGENTS.md".to_string()
        } else {
            rules.path.display().to_string()
        };
        let sync_enabled = live
            .sync
            .as_ref()
            .is_some_and(|s| s.enabled && s.config.sync_agents_md);

        let status_summary = if has_content {
            format!(
                "已配置 · {} · {}",
                format_bytes(rules.bytes as u64),
                if sync_enabled {
                    "已开启多设备同步"
                } else {
                    "仅保存在本机"
                }
            )
        } else if rules.exists {
            "文件为空 · 点击右侧开始编写".to_string()
        } else {
            "尚未创建 · 编写后可同步给所有已选 AI 工具".to_string()
        };

        let tx_edit = live.tx.clone();
        let initial_content = rules.content.clone();
        let path_for_sheet = path_display.clone();
        let reduce_motion = self.reduce_motion();

        let preview_lines: Vec<&str> = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(4)
            .collect();
        let total_non_empty = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();

        let mut section = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::GROUP,
                                p.text_primary,
                                "全局规则 (AGENTS.md)",
                            ))
                            .child(text(type_scale::SUB, p.text_secondary, status_summary)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("agents-rules-goto-sync")
                                    .label("多设备同步")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.goto(PageId::Settings(SettingsSection::Sync));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("agents-edit-global-rules")
                                    .label(if has_content {
                                        "编辑规则"
                                    } else {
                                        "创建规则"
                                    })
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        open_agents_md_sheet(
                                            window,
                                            cx,
                                            tx_edit.clone(),
                                            path_for_sheet.clone(),
                                            initial_content.clone(),
                                            reduce_motion,
                                        );
                                    })),
                            ),
                    ),
            )
            .child(mono(p.text_tertiary(), path_display, cx));

        if preview_lines.is_empty() {
            section = section.child(text(
                type_scale::SUB,
                p.text_secondary,
                "在这里写下所有 AI 工具通用的协作习惯与约束，同步时会自动写入各工具的规则文件。",
            ));
        } else {
            let mut preview_box = div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(2.));
            for line in preview_lines {
                preview_box = preview_box.child(
                    mono(p.text_primary, line.to_string(), cx)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                );
            }
            if total_non_empty > 4 {
                preview_box = preview_box.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("共 {total_non_empty} 行规则，点击「编辑规则」查看完整内容"),
                ));
            }
            section = section.child(preview_box);
        }

        section
    }

    /// Navigate to `PageId::Agents` and expand/focus a specific agent tool (used by tray jumps).
    pub fn navigate_to_agent(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.pending_focus_agent = Some(plugin_id);
        }
        self.navigate_to(PageId::Agents, cx);
    }

    /// Open the global `AGENTS.md` editor sheet directly from any page (e.g. Sync settings jump).
    pub(super) fn open_global_rules_editor(&self, window: &mut Window, cx: &mut App) {
        let Some(live) = &self.live else { return };
        let rules = &live.global_rules;
        let path_display = if rules.path.as_os_str().is_empty() {
            "~/.zenpie/config/AGENTS.md".to_string()
        } else {
            rules.path.display().to_string()
        };
        open_agents_md_sheet(
            window,
            cx,
            live.tx.clone(),
            path_display,
            rules.content.clone(),
            self.reduce_motion(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn save_agent_context_cap(
        &mut self,
        plugin_id: &str,
        agent_id: &str,
        display_name: &str,
        current_model_policy: &ModelPolicyDto,
        cap: Option<u64>,
        synced: bool,
        cx: &mut Context<Self>,
    ) {
        let mut next_mp = current_model_policy.clone();
        match cap {
            Some(tokens) => {
                next_mp
                    .per_agent_max_context_tokens
                    .insert(agent_id.to_string(), tokens);
            }
            None => {
                next_mp.per_agent_max_context_tokens.remove(agent_id);
            }
        }
        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
            let label = cap
                .map(format_context_tokens)
                .unwrap_or_else(|| "跟随全局".to_string());
            live.message = Some(format!("已将 {display_name} 上下文上限设为 {label}"));
        }
        with_agents_ui(|s| {
            s.context_resync_hint_agent = synced.then(|| plugin_id.to_string());
        });
        cx.notify();
    }

    fn apply_agent_policy(
        &mut self,
        plugin_id: &str,
        policy: AgentSyncPolicy,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = policy.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy,
            });
        }
        cx.notify();
    }

    fn save_agent_reasoning_effort(
        &mut self,
        plugin_id: &str,
        agent_id: &str,
        current_policy: &AgentSyncPolicy,
        current_model_policy: &ModelPolicyDto,
        effort: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut next_mp = current_model_policy.clone();
        match effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                next_mp
                    .per_agent_reasoning_effort
                    .insert(agent_id.to_string(), val.to_string());
            }
            None => {
                next_mp.per_agent_reasoning_effort.remove(agent_id);
            }
        }
        let mut next_agent_pol = current_policy.clone();
        next_agent_pol.reasoning_effort = effort
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = next_agent_pol.clone();
            }
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy: next_agent_pol,
            });
        }
        cx.notify();
    }

    /// Smooth `animate_sheet_enter` 520px right-hand diff & rollback drawer.
    fn agent_preview_drawer(
        &self,
        live: &LiveMatrix,
        pid: &str,
        preview: &zenpie_agent::Preview,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let pid_apply = pid.to_string();
        let pid_rb = pid.to_string();
        let preview_apply = preview.clone();
        let has_changes = !preview.changes.is_empty();
        let row_opt = live.agent_rows.iter().find(|r| r.plugin_id == pid);
        let display_name = row_opt
            .map(|r| friendly_tool_name(&r.plugin_id, &r.name))
            .unwrap_or_else(|| friendly_tool_name(pid, pid));
        let last_snapshot = row_opt.and_then(|r| r.last_snapshot.clone());

        let mut diff_box = scroll_column("live-agent-diff")
            .px(px(20.))
            .pt(px(16.))
            .gap(px(12.));

        if !has_changes {
            diff_box = diff_box.child(
                tonal_section(p)
                    .p(px(16.))
                    .gap(px(6.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "配置已是最新，无需改动",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "该工具的模型、工具集、技能与全局规则已和当前设置一致。",
                    )),
            );
        } else {
            diff_box = diff_box.child(text(
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "即将修改 {} 个文件，写入前会自动备份原文件，随时可一键还原。",
                    preview.changes.len()
                ),
            ));
            for ch in &preview.changes {
                let change_kind = match (&ch.before, &ch.after) {
                    (None, Some(_)) => Some(("新建", p.ok)),
                    (Some(_), None) => Some(("删除", p.error)),
                    _ => Some(("修改", p.text_secondary)),
                };
                let mut file_section = tonal_section(p).p(px(12.)).gap(px(3.)).child(
                    div()
                        .pb(px(4.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            mono(p.text_primary, ch.path.clone(), cx)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                        .when_some(change_kind, |d, (lbl, col)| {
                            d.child(text(type_scale::SUB, col, lbl).flex_none())
                        }),
                );
                let diff_lines = unified_diff_lines(ch.before.as_deref(), ch.after.as_deref());
                if diff_lines.is_empty() {
                    file_section =
                        file_section.child(mono(p.text_secondary, "  （内容无变动）", cx));
                } else {
                    for dl in diff_lines.iter().take(80) {
                        file_section = file_section.child(diff_line_row(p, dl.kind, &dl.text, cx));
                    }
                    if diff_lines.len() > 80 {
                        file_section = file_section.child(mono(
                            p.text_secondary,
                            format!("… 其余 {} 行已省略", diff_lines.len() - 80),
                            cx,
                        ));
                    }
                }
                diff_box = diff_box.child(file_section);
            }
        }

        let panel = div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.outline_variant()))
            .child(
                div()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(c(p.outline_variant()))
                    .child(div().flex().flex_col().gap(px(2.)).child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{display_name} · 改动预览"),
                    )))
                    .child(
                        Button::new("close-agent-preview")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.agent_preview = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(diff_box)
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .child(div().when_some(last_snapshot, |d, snap_id| {
                        d.child(
                            Button::new("agent-drawer-rollback")
                                .label("还原上次备份")
                                .icon(IconName::Undo2)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::RollbackAgentSync {
                                            plugin_id: pid_rb.clone(),
                                            snapshot: snap_id.clone(),
                                        });
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Button::new("agent-cancel").label("关闭").ghost().on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                }),
                            ))
                            .when(has_changes, |d| {
                                d.child(
                                    Button::new("agent-apply")
                                        .label("确认并同步")
                                        .primary()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let _ = live.tx.send(Command::ApplyAgentSync {
                                                    plugin_id: pid_apply.clone(),
                                                    preview: preview_apply.clone(),
                                                });
                                            }
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            );

        animate_sheet_enter(
            panel,
            SharedString::from(format!("agent-preview-sheet-{pid}")),
            self.reduce_motion(),
        )
    }
}

struct AgentsMdEditorSheet {
    tx: UnboundedSender<Command>,
    path_display: String,
    editor: Entity<TextareaState>,
    reduce_motion: bool,
}

fn open_agents_md_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    path_display: String,
    initial_content: String,
    reduce_motion: bool,
) {
    let editor = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(18)
            .default_value(initial_content)
            .placeholder(
                "# Global Agent Instructions\n\n在这里输入所有 AI 工具通用的协作习惯与规则…",
            )
    });
    let focus_target = editor.clone();
    let view = cx.new(|_| AgentsMdEditorSheet {
        tx,
        path_display,
        editor,
        reduce_motion,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(640.))
            .overlay_closable(false)
            .title("编辑全局规则 (AGENTS.md)")
            .child(view.clone())
    });
}

impl Render for AgentsMdEditorSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let is_empty = self.editor.read(cx).value().trim().is_empty();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(format!(
                "保存路径：{}（保存后可在工具列表中一键同步，或随多设备同步到其他电脑）",
                self.path_display
            )))
            .child(Textarea::new(&self.editor).h(px(380.)))
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(is_empty, |d| {
                        d.child(
                            Button::new("agents-md-insert-template")
                                .label("填入常用模板")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.editor.update(cx, |state, cx| {
                                        state.set_value(AGENTS_MD_TEMPLATE, window, cx);
                                    });
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("agents-md-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("agents-md-save")
                                    .label("保存规则")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let content = this.editor.read(cx).value().to_string();
                                        let _ = this.tx.send(Command::SaveGlobalRules { content });
                                        window.close_sheet(cx);
                                    })),
                            ),
                    ),
            );

        animate_sheet_enter(body, "agents-md-sheet-body", self.reduce_motion)
    }
}

struct AgentDefaultModelSheet {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    model_policy: ModelPolicyDto,
    gateway_default: Option<String>,
    entries: Vec<ModelPickerEntry>,
    selected_provider: Option<String>,
    filter: Entity<InputState>,
    custom_model: Entity<InputState>,
    reduce_motion: bool,
    _filter_sub: Subscription,
}

#[allow(clippy::too_many_arguments)]
fn open_agent_model_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    model_policy: ModelPolicyDto,
    gateway_default: Option<String>,
    entries: Vec<ModelPickerEntry>,
    reduce_motion: bool,
) {
    let filter = cx.new(|cx| {
        InputState::new(window, cx).placeholder("搜索模型名称或供应商（如 claude / ZenMux）…")
    });
    let custom_model = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(policy.default_model.clone().unwrap_or_default())
            .placeholder("手动填写模型 ID，或用 供应商/模型 指定来源")
    });
    let focus_target = filter.clone();
    let title = format!("选择 {} 默认模型", agent_name);
    let view = cx.new(|cx: &mut Context<AgentDefaultModelSheet>| {
        let filter_sub = cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        AgentDefaultModelSheet {
            tx,
            plugin_id,
            agent_name,
            policy,
            model_policy,
            gateway_default,
            entries,
            selected_provider: None,
            filter,
            custom_model,
            reduce_motion,
            _filter_sub: filter_sub,
        }
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(540.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl AgentDefaultModelSheet {
    fn save_choice(&self, choice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (next_policy, next_mp) = apply_agent_model_choice(
            &self.plugin_id,
            &self.policy,
            &self.model_policy,
            self.gateway_default.as_deref(),
            &self.entries,
            choice,
        );
        if next_mp != self.model_policy {
            let _ = self.tx.send(Command::SaveModelPolicy(next_mp));
        }
        let _ = self.tx.send(Command::SaveAgentSyncPolicy {
            plugin_id: self.plugin_id.clone(),
            policy: next_policy,
        });
        window.close_sheet(cx);
    }

    fn provider_filters(&self) -> Vec<(String, String)> {
        let mut map = BTreeMap::new();
        for entry in &self.entries {
            if !entry.provider_id.is_empty() {
                let lbl = if entry.provider_label.is_empty() {
                    entry.provider_id.clone()
                } else {
                    entry.provider_label.clone()
                };
                map.entry(entry.provider_id.clone()).or_insert(lbl);
            }
        }
        map.into_iter().collect()
    }
}

impl Render for AgentDefaultModelSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let active_bg = cx.theme().sidebar_accent;
        let active_fg = cx.theme().sidebar_accent_foreground;
        let subtle_bg = cx.theme().muted;
        let hover_bg = cx.theme().list_hover;
        let border = cx.theme().border;
        let mono_family = cx.theme().mono_font_family.clone();

        let query_terms: Vec<String> = self
            .filter
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|s| !s.is_empty())
            .collect();
        let current = self
            .policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let provider_filters = self.provider_filters();
        let filtered: Vec<&ModelPickerEntry> = self
            .entries
            .iter()
            .filter(|entry| {
                if let Some(pid) = self.selected_provider.as_deref()
                    && entry.provider_id != pid
                {
                    return false;
                }
                if query_terms.is_empty() {
                    return true;
                }
                let hay = format!(
                    "{} {} {} {}",
                    entry.id.to_lowercase(),
                    entry.display_model.to_lowercase(),
                    entry.provider_id.to_lowercase(),
                    entry.provider_label.to_lowercase(),
                );
                query_terms.iter().all(|t| hay.contains(t))
            })
            .collect();

        // Provider filter pills
        let mut filter_pills = div().flex().flex_wrap().items_center().gap(px(6.)).child({
            let active = self.selected_provider.is_none();
            div()
                .id("model-sheet-prov-all")
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .cursor_pointer()
                .bg(if active { active_bg } else { subtle_bg })
                .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                .flex()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(if active { active_fg } else { fg })
                        .font_weight(weight(if active { 600 } else { 500 }))
                        .child("全部来源"),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.selected_provider = None;
                    cx.notify();
                }))
        });

        for (idx, (pid, lbl)) in provider_filters.iter().enumerate() {
            let active = self.selected_provider.as_deref() == Some(pid.as_str());
            let pid_click = pid.clone();
            filter_pills = filter_pills.child(
                div()
                    .id(SharedString::from(format!("model-sheet-prov-{idx}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active { active_bg } else { subtle_bg })
                    .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(if active { active_fg } else { fg })
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .child(lbl.clone()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.selected_provider = Some(pid_click.clone());
                        cx.notify();
                    })),
            );
        }

        let follow_label = match &self.gateway_default {
            Some(gw) => {
                if let Some(found) = resolve_model_entry(gw, &self.entries) {
                    format!("跟随默认模型（{}）", found.inline_label())
                } else {
                    format!("跟随默认模型（{gw}）")
                }
            }
            None => "跟随默认模型".to_string(),
        };

        let follow_selected = current.is_none();
        let mut list_items = div().w_full().flex().flex_col().child(
            div()
                .id("agent-model-sheet-follow")
                .flex_shrink_0()
                .px(px(14.))
                .py(px(11.))
                .cursor_pointer()
                .bg(if follow_selected {
                    active_bg
                } else {
                    Hsla::transparent_black()
                })
                .hover(move |d| d.bg(if follow_selected { active_bg } else { hover_bg }))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(weight(if follow_selected { 600 } else { 500 }))
                        .text_color(if follow_selected { active_fg } else { fg })
                        .child(follow_label),
                )
                .when(follow_selected, |d| {
                    d.child(
                        Icon::new(IconName::Check)
                            .size(px(14.))
                            .text_color(active_fg),
                    )
                })
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.save_choice(None, window, cx);
                })),
        );

        if filtered.is_empty() {
            list_items = list_items
                .child(div().flex_shrink_0().h(px(1.)).bg(border))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(14.))
                        .py(px(16.))
                        .text_sm()
                        .text_color(muted)
                        .child("没有找到匹配的模型，可更换关键词或在下方手动填写模型 ID。"),
                );
        } else {
            for (idx, entry) in filtered.into_iter().enumerate() {
                let is_selected = current.is_some_and(|cur| entry.matches_model_id(cur));
                let is_gw = self
                    .gateway_default
                    .as_deref()
                    .is_some_and(|gw| entry.matches_model_id(gw));
                let picked = entry.id.clone();

                let mut meta_parts = Vec::new();
                if !entry.provider_label.is_empty() {
                    meta_parts.push(entry.provider_label.clone());
                }
                if let Some(ctx) = entry.effective_context {
                    if entry.context_capped {
                        meta_parts.push(format!("{} 上下文（已限额）", format_context_tokens(ctx)));
                    } else {
                        meta_parts.push(format!("{} 上下文", format_context_tokens(ctx)));
                    }
                }
                if !entry.reasoning_efforts.is_empty() {
                    meta_parts.push(format!("{} 档思考强度", entry.reasoning_efforts.len()));
                }
                if is_gw {
                    meta_parts.push("当前默认".to_string());
                }
                let meta_line = meta_parts.join(" · ");

                list_items = list_items
                    .child(div().flex_shrink_0().h(px(1.)).bg(border))
                    .child(
                        div()
                            .id(SharedString::from(format!("agent-model-opt-{idx}")))
                            .debug_selector(move || format!("agent-model-opt-{idx}"))
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(10.))
                            .cursor_pointer()
                            .bg(if is_selected {
                                active_bg
                            } else {
                                Hsla::transparent_black()
                            })
                            .hover(move |d| d.bg(if is_selected { active_bg } else { hover_bg }))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_family(mono_family.clone())
                                            .font_weight(weight(if is_selected {
                                                600
                                            } else {
                                                500
                                            }))
                                            .text_color(if is_selected { active_fg } else { fg })
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(entry.id.clone()),
                                    )
                                    .when(!meta_line.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_sm()
                                                .text_color(if is_selected {
                                                    active_fg
                                                } else {
                                                    muted
                                                })
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(meta_line),
                                        )
                                    }),
                            )
                            .when(is_selected, |d| {
                                d.child(
                                    Icon::new(IconName::Check)
                                        .size(px(14.))
                                        .text_color(active_fg),
                                )
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.save_choice(Some(picked.clone()), window, cx);
                            })),
                    );
            }
        }

        let list = div()
            .w_full()
            .max_h(px(330.))
            .rounded(px(12.))
            .bg(subtle_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(bounded_scroll_box("agent-model-sheet-list", 330.).child(list_items));

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(format!(
                "仅调整 {} 的默认模型，不影响其他工具或全局默认模型。",
                self.agent_name
            )))
            .child(Input::new(&self.filter))
            .when(!provider_filters.is_empty(), |d| d.child(filter_pills))
            .child(list)
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_sm().text_color(fg).child("或手动指定模型 ID"))
                    .child(Input::new(&self.custom_model))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("agent-model-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| window.close_sheet(cx)),
                            )
                            .child(
                                Button::new("agent-model-sheet-apply-custom")
                                    .label("使用此模型")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let val = this.custom_model.read(cx).value().to_string();
                                        this.save_choice(Some(val), window, cx);
                                    })),
                            ),
                    ),
            );

        animate_sheet_enter(body, "agent-model-sheet-body", self.reduce_motion)
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::{
        ModelProviderOrigin, ProviderModelItem, ProviderModelLimit, ProviderModelsEntry,
    };

    use super::*;

    #[core::prelude::v1::test]
    fn effort_labels_map_exact_plugin_levels() {
        assert_eq!(effort_display_label("off", false), "off");
        assert_eq!(effort_display_label("none", false), "off");
        assert_eq!(effort_display_label("none", true), "none");
        assert_eq!(effort_display_label("minimal", false), "minimal");
        assert_eq!(effort_display_label("low", false), "low");
        assert_eq!(effort_display_label("medium", false), "medium");
        assert_eq!(effort_display_label("high", false), "high");
        assert_eq!(effort_display_label("xhigh", false), "xhigh");
        assert_eq!(effort_display_label("max", false), "max");
    }

    #[core::prelude::v1::test]
    fn friendly_names_strip_adapter_suffix_and_only_installed_rows_partition() {
        use crate::agent_sync::{AgentPrivateState, AgentRulesSupport};

        assert_eq!(
            friendly_tool_name("agent-opencode", "OpenCode Adapter"),
            "OpenCode"
        );
        assert_eq!(friendly_tool_name("agent-zed", "Zed adapter"), "Zed");
        assert_eq!(
            friendly_tool_name("agent-claude", "Claude Code Adapter"),
            "Claude Code"
        );
        assert_eq!(
            friendly_tool_name("agent-custom", "Cursor Adapter"),
            "Cursor"
        );
        assert_eq!(
            friendly_tool_name("agent-custom", "My Tool adapter"),
            "My Tool"
        );
        assert_eq!(friendly_tool_name("agent-custom", " Adapter"), "custom");

        let make_row = |id: &str, name: &str, active: bool, detected: bool| LiveAgentRow {
            plugin_id: id.into(),
            name: name.into(),
            version: "1.0.0".into(),
            active,
            detected,
            binary_path: detected.then(|| format!("/usr/local/bin/{id}")),
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
        };

        // Only Pi & Zed installed and active -> NO secondary section, NO uninstalled synthesis!
        let only_two = vec![
            make_row("agent-pi", "Pi Adapter", true, true),
            make_row("agent-zed", "Zed Adapter", true, true),
        ];
        let (active, inactive) = partition_installed_agent_rows(&only_two);
        assert_eq!(active.len(), 2);
        assert!(inactive.is_empty());

        // Active adapter plugins whose local CLI is NOT detected (Claude/Codex/OpenCode) must NOT
        // appear in detected_rows alongside genuinely detected Pi & Zed.
        let mixed = vec![
            make_row("agent-pi", "Pi Adapter", true, true),
            make_row("agent-zed", "Zed Adapter", true, true),
            make_row("agent-claude", "Claude Code Adapter", true, false),
            make_row("agent-codex", "Codex Adapter", true, false),
            make_row("agent-opencode", "OpenCode Adapter", false, true),
        ];
        let (active2, inactive2) = partition_installed_agent_rows(&mixed);
        let active_ids: Vec<&str> = active2.iter().map(|r| r.plugin_id.as_str()).collect();
        let inactive_ids: Vec<&str> = inactive2.iter().map(|r| r.plugin_id.as_str()).collect();
        assert_eq!(active_ids, vec!["agent-pi", "agent-zed"]);
        assert_eq!(
            inactive_ids,
            vec!["agent-claude", "agent-codex", "agent-opencode"]
        );

        // Zero installed -> both empty.
        let (active0, inactive0) = partition_installed_agent_rows(&[]);
        assert!(active0.is_empty());
        assert!(inactive0.is_empty());
    }

    #[core::prelude::v1::test]
    fn switching_models_reconciles_thinking_effort_adaptively_and_clears_non_reasoning() {
        let entries = vec![
            ModelPickerEntry {
                id: "gpt-4o".into(),
                display_model: "gpt-4o".into(),
                provider_id: "openai".into(),
                provider_label: "OpenAI".into(),
                native_context: Some(128_000),
                effective_context: Some(128_000),
                context_capped: false,
                reasoning_efforts: vec![],
            },
            ModelPickerEntry {
                id: "claude-sonnet-4-6".into(),
                display_model: "claude-sonnet-4-6".into(),
                provider_id: "anthropic".into(),
                provider_label: "Anthropic".into(),
                native_context: Some(1_000_000),
                effective_context: Some(1_000_000),
                context_capped: false,
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
            },
            ModelPickerEntry {
                id: "gpt-5".into(),
                display_model: "gpt-5".into(),
                provider_id: "openai".into(),
                provider_label: "OpenAI".into(),
                native_context: Some(400_000),
                effective_context: Some(400_000),
                context_capped: false,
                reasoning_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                ],
            },
        ];

        // 1. From unset effort -> Claude 4.6 defaults automatically to highest supported (`max`).
        let (pol1, mp1) = apply_agent_model_choice(
            "agent-opencode",
            &AgentSyncPolicy::default(),
            &ModelPolicyDto::default(),
            None,
            &entries,
            Some("claude-sonnet-4-6".into()),
        );
        assert_eq!(pol1.default_model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(pol1.reasoning_effort.as_deref(), Some("max"));
        assert_eq!(
            mp1.per_agent_reasoning_effort
                .get("opencode")
                .map(String::as_str),
            Some("max")
        );

        // 2. From Claude 4.6 (`max`) -> GPT-5 (`low..xhigh`): adapts automatically to `xhigh`.
        let (pol2, mp2) = apply_agent_model_choice(
            "agent-opencode",
            &pol1,
            &mp1,
            None,
            &entries,
            Some("gpt-5".into()),
        );
        assert_eq!(pol2.default_model.as_deref(), Some("gpt-5"));
        assert_eq!(pol2.reasoning_effort.as_deref(), Some("xhigh"));
        assert_eq!(
            mp2.per_agent_reasoning_effort
                .get("opencode")
                .map(String::as_str),
            Some("xhigh")
        );

        // 3. Supported explicit effort (`medium`) is preserved when switching between reasoning models.
        let mut pol_med = pol2.clone();
        pol_med.reasoning_effort = Some("medium".into());
        let (pol3, mp3) = apply_agent_model_choice(
            "agent-opencode",
            &pol_med,
            &mp2,
            None,
            &entries,
            Some("claude-sonnet-4-6".into()),
        );
        assert_eq!(pol3.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(
            mp3.per_agent_reasoning_effort
                .get("opencode")
                .map(String::as_str),
            Some("medium")
        );

        // 4. Switching to non-reasoning model (`gpt-4o`) clears effort completely on both policies.
        let (pol4, mp4) = apply_agent_model_choice(
            "agent-opencode",
            &pol3,
            &mp3,
            None,
            &entries,
            Some("gpt-4o".into()),
        );
        assert_eq!(pol4.default_model.as_deref(), Some("gpt-4o"));
        assert_eq!(pol4.reasoning_effort, None);
        assert!(!mp4.per_agent_reasoning_effort.contains_key("opencode"));

        // 5. Following gateway default (`None`) reconciles against the gateway default model's efforts.
        let (pol5, mp5) =
            apply_agent_model_choice("agent-opencode", &pol4, &mp4, Some("gpt-5"), &entries, None);
        assert_eq!(pol5.default_model, None);
        assert_eq!(pol5.reasoning_effort.as_deref(), Some("xhigh"));
        assert_eq!(
            mp5.per_agent_reasoning_effort
                .get("opencode")
                .map(String::as_str),
            Some("xhigh")
        );
    }

    #[core::prelude::v1::test]
    fn context_formatter_handles_power_of_two_and_decimal() {
        assert_eq!(format_context_tokens(524_288), "512K");
        assert_eq!(format_context_tokens(200_000), "200K");
        assert_eq!(format_context_tokens(1_048_576), "1M");
        assert_eq!(format_context_tokens(1_000_000), "1M");
    }

    #[core::prelude::v1::test]
    fn model_picker_disambiguates_duplicate_providers_and_caps_context() {
        let pm = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(64_000),
                        }),
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux Builder".into(),
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(32_000),
                        }),
                        reasoning_efforts: vec![],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                },
            ],
            ..ProviderModelsResponse::default()
        };
        let detailed = vec![InferenceModelItem {
            id: "claude-sonnet-4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "anthropic".into(),
                label: "Anthropic".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            limit: Some(ProviderModelLimit {
                context: Some(1_000_000),
                output: Some(64_000),
            }),
            ..InferenceModelItem::default()
        }];
        let policy = ModelPolicyDto {
            global_max_context_tokens: Some(524_288),
            ..ModelPolicyDto::default()
        };

        let entries =
            build_model_picker_entries(&detailed, &pm, &serde_json::json!({}), &policy, "claude");
        let anthropic = entries
            .iter()
            .find(|e| e.id == "anthropic/claude-sonnet-4")
            .expect("qualified anthropic entry");
        assert_eq!(anthropic.provider_label, "Anthropic");
        assert_eq!(anthropic.effective_context, Some(524_288));
        assert!(anthropic.context_capped);
        assert_eq!(anthropic.reasoning_efforts.len(), 3);

        let zenmux = entries
            .iter()
            .find(|e| e.id == "zenmux/claude-sonnet-4")
            .expect("qualified zenmux entry");
        assert_eq!(zenmux.provider_label, "ZenMux Builder");
        assert_eq!(zenmux.effective_context, Some(200_000));
        assert!(!zenmux.context_capped);
        assert!(zenmux.reasoning_efforts.is_empty());
        // Colliding single-provider entries must not also emit a duplicate bare entry.
        assert_eq!(entries.len(), 2);
    }

    #[core::prelude::v1::test]
    fn model_picker_hides_disabled_vendors_and_never_duplicates_single_provider_glm() {
        use zenpie_api::{PoolKeyStatus, PoolStatus, ProviderModelFetchStatus};

        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm-bigmodel-coding".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    health: "healthy".into(),
                    ..Default::default()
                }],
            },
            PoolStatus {
                plugin: "provider-minimax".into(),
                pool: "minimax-cn".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    health: "healthy".into(),
                    ..Default::default()
                }],
            },
            PoolStatus {
                plugin: "provider-zenmux".into(),
                pool: "zenmux-builder".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    health: "healthy".into(),
                    ..Default::default()
                }],
            },
        ];

        let pm = ProviderModelsResponse {
            providers: vec![
                // Unconfigured GLM Pay As You Go (no keypool) MUST NEVER leak.
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel".into(),
                    label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                    pool: "glm-bigmodel".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                // Configured GLM Coding Plan with 1 enabled model + 1 disabled model.
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel-coding".into(),
                    label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                    pool: "glm-bigmodel-coding".into(),
                    selection_mode: "allowlist".into(),
                    models: vec![
                        ProviderModelItem {
                            id: "glm-5.4".into(),
                            enabled: true,
                            limit: Some(ProviderModelLimit {
                                context: Some(1_048_576),
                                output: Some(64_000),
                            }),
                            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "glm-4.5".into(),
                            enabled: false,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
                // Configured MiniMax (China) with 1 enabled model.
                ProviderModelsEntry {
                    plugin_id: "provider-minimax".into(),
                    provider_id: "minimax-cn".into(),
                    label: "MiniMax (China)".into(),
                    pool: "minimax-cn".into(),
                    selection_mode: "allowlist".into(),
                    models: vec![ProviderModelItem {
                        id: "MiniMax-M4".into(),
                        enabled: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                // Configured ZenMux Builder Plan with 1 enabled model + multiple disabled vendor-prefixed models.
                ProviderModelsEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-builder".into(),
                    label: "ZenMux Builder Plan".into(),
                    pool: "zenmux-builder".into(),
                    selection_mode: "allowlist".into(),
                    models: vec![
                        ProviderModelItem {
                            id: "anthropic/claude-sonnet-4".into(),
                            enabled: true,
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "atria-asi/model-x".into(),
                            enabled: false,
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "baidu/ernie-x1".into(),
                            enabled: false,
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "deepseek/deepseek-r1".into(),
                            enabled: false,
                            ..Default::default()
                        },
                        ProviderModelItem {
                            id: "qwen/qwen3-coder".into(),
                            enabled: false,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Detailed models returned by /v1/models (even if a stale duplicate qualified entry crept in).
        let detailed = vec![
            InferenceModelItem {
                id: "glm-5.4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-glm".into(),
                    provider: "glm-bigmodel-coding".into(),
                    label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..Default::default()
            },
            InferenceModelItem {
                id: "glm-bigmodel-coding/glm-5.4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-glm".into(),
                    provider: "glm-bigmodel-coding".into(),
                    label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..Default::default()
            },
            InferenceModelItem {
                id: "MiniMax-M4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-minimax".into(),
                    provider: "minimax-cn".into(),
                    label: "MiniMax (China)".into(),
                }],
                ..Default::default()
            },
            InferenceModelItem {
                id: "anthropic/claude-sonnet-4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux-builder".into(),
                    label: "ZenMux Builder Plan".into(),
                }],
                ..Default::default()
            },
        ];

        // Legacy router_settings containing ALL disabled ZenMux vendor routes + unconfigured GLM PayG.
        let router_settings = serde_json::json!({
            "default_route": "MiniMax-M4",
            "routes": [
                {"name": "glm-5.4", "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"}]},
                {"name": "glm-4.5", "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-4.5"}]},
                {"name": "atria-asi/model-x", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "atria-asi/model-x"}]},
                {"name": "baidu/ernie-x1", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}]},
                {"name": "deepseek/deepseek-r1", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-r1"}]},
                {"name": "qwen/qwen3-coder", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "qwen/qwen3-coder"}]}
            ]
        });

        let entries = build_model_picker_entries_with_keypools(
            &detailed,
            &pm,
            &router_settings,
            &ModelPolicyDto::default(),
            "zed",
            Some(&keypools),
        );

        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["glm-5.4", "MiniMax-M4", "anthropic/claude-sonnet-4"],
            "ONLY enabled models from configured providers may appear, with zero bare+prefixed duplicates"
        );

        // Provider filter chips must contain ONLY the 3 configured providers — NEVER bogus vendor prefixes!
        let provider_ids: BTreeSet<&str> = entries
            .iter()
            .filter(|e| !e.provider_id.is_empty())
            .map(|e| e.provider_id.as_str())
            .collect();
        assert_eq!(
            provider_ids,
            BTreeSet::from(["glm-bigmodel-coding", "minimax-cn", "zenmux-builder"])
        );
        assert!(!provider_ids.contains("anthropic"));
        assert!(!provider_ids.contains("baidu"));
        assert!(!provider_ids.contains("deepseek"));
        assert!(!provider_ids.contains("qwen"));
        assert!(!provider_ids.contains("glm-bigmodel"));

        // Legacy saved qualified ID `glm-bigmodel-coding/glm-5.4` still resolves to the single `glm-5.4` entry.
        let resolved =
            resolve_model_entry("glm-bigmodel-coding/glm-5.4", &entries).expect("resolved glm");
        assert_eq!(resolved.id, "glm-5.4");
        assert_eq!(resolved.reasoning_efforts.len(), 3);
        assert!(resolved.matches_model_id("glm-bigmodel-coding/glm-5.4"));
    }

    #[core::prelude::v1::test]
    fn agent_row_columns_align_model_and_effort_pills_identically_across_rows() {
        let normal = AgentRowColumns::compute(false, true);
        assert!(normal.show_effort_col);
        assert_eq!(normal.name_w, AgentRowColumns::NORMAL_NAME_W);
        assert_eq!(normal.model_w, AgentRowColumns::NORMAL_MODEL_W);
        assert_eq!(normal.effort_w, AgentRowColumns::NORMAL_EFFORT_W);
        assert_eq!(normal.context_w, AgentRowColumns::NORMAL_CONTEXT_W);
        // Every row uses the same fixed offsets regardless of model/provider label length.
        assert_eq!(normal.model_col_x(), 126.0);
        assert_eq!(normal.effort_col_x(), 338.0);
        assert_eq!(normal.context_col_x(), 500.0);
        // Wide enough for canonical English effort labels (`思考强度: minimal/medium/xhigh`) at 1.5x DPI.
        assert!(normal.effort_w >= 152.0);
        // Fits comfortably within MIN_WINDOW (960px) inner width (~796px) including trailing actions.
        assert!(normal.context_col_x() + normal.context_w + 180.0 <= 796.0);

        let no_effort = AgentRowColumns::compute(false, false);
        assert!(!no_effort.show_effort_col);
        assert_eq!(no_effort.effort_w, 0.0);
        assert_eq!(no_effort.context_col_x(), 338.0);

        let drawer = AgentRowColumns::compute(true, true);
        assert!(drawer.show_effort_col);
        assert!(drawer.model_w < normal.model_w);
        assert!(drawer.effort_col_x() < normal.effort_col_x());
        assert!(drawer.context_col_x() < normal.context_col_x());
    }

    #[core::prelude::v1::test]
    fn model_picker_never_steals_reasoning_efforts_across_providers() {
        let pm = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux".into(),
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        reasoning_efforts: vec![],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                },
            ],
            ..ProviderModelsResponse::default()
        };
        let detailed = vec![
            InferenceModelItem {
                id: "anthropic/claude-sonnet-4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "zenmux/claude-sonnet-4".into(),
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux".into(),
                    label: "ZenMux".into(),
                }],
                reasoning_efforts: vec![],
                ..InferenceModelItem::default()
            },
        ];

        let entries = build_model_picker_entries(
            &detailed,
            &pm,
            &serde_json::json!({}),
            &ModelPolicyDto::default(),
            "opencode",
        );
        let zenmux = entries
            .iter()
            .find(|e| e.id == "zenmux/claude-sonnet-4")
            .expect("zenmux entry");
        assert!(
            zenmux.reasoning_efforts.is_empty(),
            "provider with empty reasoning_efforts must not borrow efforts from another provider"
        );
    }

    #[core::prelude::v1::test]
    fn model_picker_excludes_pure_passthrough_models_while_preserving_mixed_chat_models() {
        let pm = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux".into(),
                label: "ZenMux".into(),
                models: vec![
                    ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        protocols: vec!["anthropic".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "omni-chat-embed".into(),
                        protocols: vec!["openai_chat".into(), "embeddings".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "text-embedding-3-large".into(),
                        protocols: vec!["embeddings".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };
        let detailed = vec![
            InferenceModelItem {
                id: "claude-sonnet-4".into(),
                protocols: vec!["anthropic".into()],
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux".into(),
                    label: "ZenMux".into(),
                }],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "omni-chat-embed".into(),
                protocols: vec!["openai_chat".into(), "embeddings".into()],
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux".into(),
                    label: "ZenMux".into(),
                }],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "text-embedding-3-large".into(),
                protocols: vec!["embeddings".into()],
                providers: vec![ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux".into(),
                    label: "ZenMux".into(),
                }],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "peer-gpu/bge-reranker-v2".into(),
                owned_by: "peer:peer-gpu".into(),
                protocols: vec!["rerank".into()],
                ..InferenceModelItem::default()
            },
        ];

        let entries = build_model_picker_entries(
            &detailed,
            &pm,
            &serde_json::json!({}),
            &ModelPolicyDto::default(),
            "opencode",
        );
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["claude-sonnet-4", "omni-chat-embed"]);
    }

    #[core::prelude::v1::test]
    fn agent_model_sheet_scrolls_smoothly_with_200_models() {
        gpui_kit::run_test(
            1,
            &[0],
            1,
            &mut |dispatcher, _seed| {
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                let entries: Vec<ModelPickerEntry> = (0..200)
                    .map(|idx| ModelPickerEntry {
                        id: format!("zenmux/model-{idx:03}"),
                        display_model: format!("model-{idx:03}"),
                        provider_id: "zenmux-builder".into(),
                        provider_label: "ZenMux Builder".into(),
                        native_context: Some(200_000),
                        effective_context: Some(200_000),
                        context_capped: false,
                        reasoning_efforts: if idx % 2 == 0 {
                            vec!["low".into(), "medium".into(), "high".into()]
                        } else {
                            vec![]
                        },
                    })
                    .collect();

                let (_, cx) = cx.add_window_view(|window, cx| {
                    let filter = cx.new(|cx| InputState::new(window, cx));
                    let custom_model = cx.new(|cx| InputState::new(window, cx));
                    let filter_sub =
                        cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
                            if matches!(event, InputEvent::Change) {
                                cx.notify();
                            }
                        });
                    AgentDefaultModelSheet {
                        tx,
                        plugin_id: "agent-opencode".into(),
                        agent_name: "OpenCode".into(),
                        policy: AgentSyncPolicy::default(),
                        model_policy: ModelPolicyDto::default(),
                        gateway_default: Some("zenmux/model-000".into()),
                        entries,
                        selected_provider: None,
                        filter,
                        custom_model,
                        reduce_motion: true,
                        _filter_sub: filter_sub,
                    }
                });
                let cx: &mut VisualTestContext = cx;
                let draw = |cx: &mut VisualTestContext| {
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        _ = window.draw(cx);
                    });
                };
                draw(cx);

                let first = cx
                    .debug_bounds("agent-model-opt-0")
                    .expect("agent-model-opt-0 rendered");
                assert!(
                    f32::from(first.size.height) >= 24.0,
                    "row height must not collapse under flex shrink: {:?}",
                    first.size.height
                );
                let y0 = first.origin.y;
                let scroll_pt = point(first.origin.x + px(40.), first.origin.y + px(10.));
                cx.simulate_event(ScrollEvent {
                    position: scroll_pt,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
                    ..Default::default()
                });
                draw(cx);

                let moved = cx
                    .debug_bounds("agent-model-opt-0")
                    .map(|b| b.origin.y)
                    .unwrap_or(y0);
                assert!(
                    moved < y0,
                    "200-model agent picker list must scroll upward: y0={y0:?}, moved={moved:?}"
                );
                drop(exec);
            },
            None,
        );
    }
}
