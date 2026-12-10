//! Google Material 3 live pages for:
//! - `模型供应商` (`PageId::Providers`, `models_tab == 0`): calm header, live search, network-zone
//!   filter, tabular summary strip, two-level brand-family Master-Detail hierarchy (Level 1 brand
//!   rail + Level 2 region/billing plan rows with unified M3 button hierarchy and dedicated
//!   optional quota/extra-credential management), 520px per-provider model enable/disable selector,
//!   custom interfaces, remote peers, and inactive provider activation;
//! - `路由与限制` (`PageId::Routing`, `models_tab == 1`): Material 3 two-level sub-navigation
//!   workspace (`上下文与思考强度`, `路线与别名` with custom vs. collapsed auto-discovered routes,
//!   `协议转换`, and conditional `请求处理`).

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::base::Disableable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    KeyPoolSpec, MiddlewareErrorPolicy, ModelPolicyDto, NetworkZone, PeerHealth, PeerInfo,
    PipelineSurface, PluginUiDescribe, PoolKeyStatus, PoolStatus, ProtocolLossyMode,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelFetchStatus, ProviderModelsEntry,
    ProviderQuotaResponse, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
};

use super::components::{
    c, dot, empty_state_card, mask_account, metric_text, mono, page_header_bar, scaled_rem,
    scroll_column, section_divider, section_heading, status_color, status_pill, subtle_pill, text,
    tonal_section, weight,
};
use super::key_sheet::{
    KeyPoolOption, RouteCatalog, RouteModelOption, RoutePeerOption, RouteProviderOption,
    effective_extra_pools, format_context_tokens, format_extra_pool_subtitle,
    format_protocols_line, open_add_key_sheet, open_edit_key_sheet, open_provider_keys_sheet,
    open_provider_keys_sheet_for_pool, open_provider_login_sheet, open_provider_models_sheet,
    open_provider_std_instance_sheet, open_router_alias_sheet, open_router_route_sheet,
    primary_pools_for_plugin, resolve_extra_pools, router_config_to_legacy_settings,
};
use super::motion::state_layer_hover;
use super::state::{LiveMatrix, pipeline_status_to_config};
use super::*;
use crate::hub::{router_aliases_from_settings, router_routes_from_settings};
use crate::plugins::InstalledPluginRow;
use crate::session::{Command, LiveAgentRow};

// =========================================================================
// Pure data helpers & global UI view cache (keeps ShellView untouched)
// =========================================================================

/// 2nd-level sub-navigation sections inside `PageId::Routing` (`路由与限制`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum RoutingSection {
    #[default]
    ModelPolicy,
    Routes,
    Protocol,
    Pipeline,
}

impl RoutingSection {
    fn as_key(self) -> &'static str {
        match self {
            Self::ModelPolicy => "policy",
            Self::Routes => "routes",
            Self::Protocol => "protocol",
            Self::Pipeline => "pipeline",
        }
    }
}

/// Selects the `路由与限制` sub-section the next render shows (rail clicks and deep links).
pub(super) fn select_routing_section(section: RoutingSection, cx: &mut App) {
    if !cx.has_global::<ModelsUiGlobal>() {
        cx.set_global(ModelsUiGlobal::default());
    }
    cx.global_mut::<ModelsUiGlobal>().selected_routing_section = section;
}

/// Pre-selects a provider brand group (by group key, `plugin_id`, or `provider_id`) when jumping to `PageId::Providers`.
pub(super) fn select_provider_group(key_or_id: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<ModelsUiGlobal>() {
        cx.set_global(ModelsUiGlobal::default());
    }
    cx.global_mut::<ModelsUiGlobal>().selected_provider_group = Some(key_or_id.into());
}

fn resolve_routing_section(selected: RoutingSection, has_middlewares: bool) -> RoutingSection {
    if selected == RoutingSection::Pipeline && !has_middlewares {
        RoutingSection::ModelPolicy
    } else {
        selected
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoutingSearchTarget {
    DefaultModel,
    AutoRoutes,
}

#[derive(Default)]
pub(super) struct ModelsWindowState {
    pub(in crate::ui) provider_search_query: String,
    provider_search_view: Option<Entity<ProviderSearchBarView>>,
    policy_panel_view: Option<Entity<ModelPolicyPanelView>>,
    requested_plugin_uis: BTreeSet<String>,
    auto_routes_search_query: String,
    auto_routes_search_view: Option<Entity<RoutingSearchBarView>>,
    auto_routes_page: usize,
    default_route_search_query: String,
    default_route_search_view: Option<Entity<RoutingSearchBarView>>,
    default_route_page: usize,
    pending_delete_std_instance: Option<String>,
}

#[derive(Default)]
struct ModelsUiGlobal {
    selected_provider_group: Option<String>,
    selected_region_filter: BTreeMap<String, usize>,
    selected_routing_section: RoutingSection,
    show_auto_routes: bool,
    default_route_picker_open: bool,
}

impl Global for ModelsUiGlobal {}

pub(super) struct RoutingSearchBarView {
    shell: WeakEntity<ShellView>,
    target: RoutingSearchTarget,
    placeholder: &'static str,
    clear_id: &'static str,
    input: Option<Entity<InputState>>,
    _sub: Option<Subscription>,
}

impl Render for RoutingSearchBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = self.target;
        if self.input.is_none() {
            let existing = self
                .shell
                .upgrade()
                .map(|shell| {
                    let state = shell.read(cx).models_ui.borrow();
                    match target {
                        RoutingSearchTarget::DefaultModel => {
                            state.default_route_search_query.clone()
                        }
                        RoutingSearchTarget::AutoRoutes => state.auto_routes_search_query.clone(),
                    }
                })
                .unwrap_or_default();
            let placeholder = self.placeholder;
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(existing)
            });
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, state, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let val = state.read(cx).value().to_string();
                        if let Some(shell) = this.shell.upgrade() {
                            shell.update(cx, |shell, cx| {
                                let mut m = shell.models_ui.borrow_mut();
                                match target {
                                    RoutingSearchTarget::DefaultModel => {
                                        m.default_route_search_query = val;
                                        m.default_route_page = 0;
                                    }
                                    RoutingSearchTarget::AutoRoutes => {
                                        m.auto_routes_search_query = val;
                                        m.auto_routes_page = 0;
                                    }
                                }
                                cx.notify();
                            });
                        }
                    }
                },
            );
            self.input = Some(input);
            self._sub = Some(sub);
        }

        let has_query = self
            .input
            .as_ref()
            .is_some_and(|i| !i.read(cx).value().trim().is_empty());

        div()
            .debug_selector(move || match target {
                RoutingSearchTarget::DefaultModel => "routing-default-search-bar".to_string(),
                RoutingSearchTarget::AutoRoutes => "routing-auto-search-bar".to_string(),
            })
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .when_some(self.input.as_ref(), |d, input| {
                d.child(div().flex_1().min_w_0().child(Input::new(input)))
            })
            .when(has_query, |d| {
                d.child(
                    Button::new(self.clear_id)
                        .icon(IconName::Close)
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(input) = &this.input {
                                input.update(cx, |s, cx| {
                                    s.set_value(String::new(), window, cx);
                                });
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |shell, cx| {
                                    let mut m = shell.models_ui.borrow_mut();
                                    match target {
                                        RoutingSearchTarget::DefaultModel => {
                                            m.default_route_search_query.clear();
                                            m.default_route_page = 0;
                                        }
                                        RoutingSearchTarget::AutoRoutes => {
                                            m.auto_routes_search_query.clear();
                                            m.auto_routes_page = 0;
                                        }
                                    }
                                    cx.notify();
                                });
                            }
                            cx.notify();
                        })),
                )
            })
    }
}

pub(super) struct ProviderSearchBarView {
    shell: WeakEntity<ShellView>,
    input: Option<Entity<InputState>>,
    _sub: Option<Subscription>,
}

impl Render for ProviderSearchBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.input.is_none() {
            let existing = self
                .shell
                .upgrade()
                .map(|shell| {
                    shell
                        .read(cx)
                        .models_ui
                        .borrow()
                        .provider_search_query
                        .clone()
                })
                .unwrap_or_default();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索供应商或模型…")
                    .default_value(existing)
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if let Some(shell) = this.shell.upgrade() {
                        shell.update(cx, |shell, cx| {
                            shell.models_ui.borrow_mut().provider_search_query = val;
                            cx.notify();
                        });
                    }
                }
            });
            self.input = Some(input);
            self._sub = Some(sub);
        }

        let has_query = self
            .input
            .as_ref()
            .is_some_and(|i| !i.read(cx).value().trim().is_empty());

        div()
            .debug_selector(|| "provider-search-bar".to_string())
            .w(px(300.))
            .flex()
            .items_center()
            .gap(px(6.))
            .when_some(self.input.as_ref(), |d, input| {
                d.child(div().flex_1().min_w_0().child(Input::new(input)))
            })
            .when(has_query, |d| {
                d.child(
                    Button::new("models-clear-search")
                        .icon(IconName::Close)
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(input) = &this.input {
                                input.update(cx, |s, cx| {
                                    s.set_value(String::new(), window, cx);
                                });
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |shell, cx| {
                                    shell.models_ui.borrow_mut().provider_search_query.clear();
                                    cx.notify();
                                });
                            }
                            cx.notify();
                        })),
                )
            })
    }
}

/// Installed/overridden AI tool row for per-tool context cap & reasoning effort overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PolicyToolRow {
    id: String,
    label: String,
    detected: bool,
}

const GLOBAL_CTX_PRESETS: [(&str, Option<u64>); 6] = [
    ("不限制", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const TOOL_CTX_PRESETS: [(&str, Option<u64>); 6] = [
    ("继承全局", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const REASONING_EFFORT_OPTIONS: [(&str, Option<&str>); 8] = [
    ("默认", None),
    ("off", Some("none")),
    ("minimal", Some("minimal")),
    ("low", Some("low")),
    ("medium", Some("medium")),
    ("high", Some("high")),
    ("xhigh", Some("xhigh")),
    ("max", Some("max")),
];

fn matches_context_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    match (current, preset) {
        (None, None) => true,
        (Some(v), Some(131_072)) => matches!(v, 128_000 | 131_072),
        (Some(v), Some(200_000)) => v == 200_000,
        (Some(v), Some(262_144)) => matches!(v, 256_000 | 262_144),
        (Some(v), Some(524_288)) => matches!(v, 512_000 | 524_288),
        (Some(v), Some(1_048_576)) => matches!(v, 1_000_000 | 1_048_576),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn effort_option_index(current: Option<&str>) -> usize {
    let Some(norm) = current.map(|s| s.trim().to_ascii_lowercase()) else {
        return 0;
    };
    match norm.as_str() {
        "" | "default" => 0,
        "off" | "none" => 1,
        "minimal" => 2,
        "low" => 3,
        "medium" => 4,
        "high" => 5,
        "xhigh" => 6,
        "max" => 7,
        _ => 0,
    }
}

fn format_context_input_value(cap: Option<u64>) -> String {
    cap.map(|v| v.to_string()).unwrap_or_default()
}

/// Parse a user-entered context limit (supports raw integers like `524288`, `200K`, `1M`, or empty/0 for unlimited).
pub(super) fn parse_context_tokens_input(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "0"
        || trimmed == "不限制"
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Ok(None);
    }
    let clean: String = trimmed
        .chars()
        .filter(|ch| *ch != ',' && *ch != '_' && !ch.is_whitespace())
        .collect();
    let lower = clean.to_ascii_lowercase();
    let (num_str, mult) = if let Some(s) = lower.strip_suffix('k') {
        (s, 1_000u64)
    } else if let Some(s) = lower.strip_suffix('m') {
        (s, 1_000_000u64)
    } else {
        (lower.as_str(), 1u64)
    };
    let base = num_str
        .parse::<u64>()
        .map_err(|_| "请输入正整数，例如 200000、200K 或 1M".to_string())?;
    if base == 0 {
        return Ok(None);
    }
    let tokens = base
        .checked_mul(mult)
        .ok_or_else(|| "输入的上下文长度超出有效范围".to_string())?;
    if tokens < 1_024 {
        return Err("上下文上限不能小于 1024".to_string());
    }
    Ok(Some(tokens))
}

fn normalize_policy_dto(dto: &ModelPolicyDto) -> ModelPolicyDto {
    let global_max_context_tokens = dto.global_max_context_tokens.filter(|&v| v > 0);
    let per_agent_max_context_tokens = dto
        .per_agent_max_context_tokens
        .iter()
        .filter_map(|(k, &v)| {
            let key = k.trim();
            (!key.is_empty() && v > 0).then(|| (key.to_string(), v))
        })
        .collect();
    let per_agent_reasoning_effort = dto
        .per_agent_reasoning_effort
        .iter()
        .filter_map(|(k, v)| {
            let key = k.trim();
            let val = v.trim().to_ascii_lowercase();
            (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val))
        })
        .collect();
    ModelPolicyDto {
        global_max_context_tokens,
        per_agent_max_context_tokens,
        per_agent_reasoning_effort,
    }
}

/// Format an installed or saved-override AI tool label cleanly without `" Adapter"` suffixes.
fn friendly_policy_tool_label(id: &str, raw_name: &str) -> String {
    match id.trim().to_ascii_lowercase().as_str() {
        "claude" => return "Claude Code".to_string(),
        "codex" => return "Codex".to_string(),
        "opencode" => return "OpenCode".to_string(),
        "zed" => return "Zed".to_string(),
        "pi" => return "Pi".to_string(),
        "dsh" => return "DSH".to_string(),
        _ => {}
    }
    let mut cleaned = raw_name.trim().to_string();
    for suffix in [" Adapter", " adapter", " 适配器"] {
        if let Some(stripped) = strip_suffix_ci(&cleaned, suffix) {
            cleaned = stripped.trim().to_string();
            break;
        }
    }
    if cleaned.is_empty() {
        id.trim().to_string()
    } else {
        cleaned
    }
}

fn collect_policy_tools_from_parts(
    agent_rows: &[LiveAgentRow],
    agents: &[String],
    policy: &ModelPolicyDto,
) -> Vec<PolicyToolRow> {
    let mut active_map: BTreeMap<String, String> = BTreeMap::new();
    let mut inactive_ids: BTreeSet<String> = BTreeSet::new();
    for row in agent_rows {
        let short = row
            .plugin_id
            .strip_prefix("agent-")
            .unwrap_or(&row.plugin_id)
            .trim()
            .to_ascii_lowercase();
        if short.is_empty() {
            continue;
        }
        if row.active && row.detected {
            active_map.insert(short.clone(), friendly_policy_tool_label(&short, &row.name));
        } else {
            inactive_ids.insert(short);
        }
    }
    for agent_id in agents {
        let short = agent_id
            .strip_prefix("agent-")
            .unwrap_or(agent_id)
            .trim()
            .to_ascii_lowercase();
        if short.is_empty() || inactive_ids.contains(&short) {
            continue;
        }
        active_map
            .entry(short.clone())
            .or_insert_with(|| friendly_policy_tool_label(&short, &short));
    }

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (id, label) in active_map {
        seen.insert(id.clone());
        out.push(PolicyToolRow {
            id,
            label,
            detected: true,
        });
    }
    for k in policy
        .per_agent_max_context_tokens
        .keys()
        .chain(policy.per_agent_reasoning_effort.keys())
    {
        let norm = k.trim().to_ascii_lowercase();
        if !norm.is_empty() && seen.insert(norm.clone()) {
            let label = friendly_policy_tool_label(&norm, &norm);
            out.push(PolicyToolRow {
                id: norm,
                label,
                detected: false,
            });
        }
    }
    out
}

fn collect_policy_tools(live: &LiveMatrix) -> Vec<PolicyToolRow> {
    collect_policy_tools_from_parts(&live.agent_rows, &live.agents, &live.model_policy)
}

pub(super) struct ModelPolicyPanelView {
    tx: UnboundedSender<Command>,
    palette: Palette,
    server_policy: ModelPolicyDto,
    draft: ModelPolicyDto,
    tools: Vec<PolicyToolRow>,
    global_ctx_input: Option<Entity<InputState>>,
    _global_ctx_sub: Option<Subscription>,
    sync_global_input_needed: bool,
    custom_tool_id: Option<String>,
    tool_ctx_input: Option<Entity<InputState>>,
    error: Option<String>,
}

impl ModelPolicyPanelView {
    fn sync_from_live(&mut self, live: &LiveMatrix, palette: Palette) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        let next_tools = collect_policy_tools(live);
        if self.tools != next_tools {
            self.tools = next_tools;
            changed = true;
        }
        let normalized_live = normalize_policy_dto(&live.model_policy);
        if normalized_live != self.server_policy {
            self.server_policy = normalized_live.clone();
            self.draft = normalized_live;
            self.sync_global_input_needed = true;
            self.error = None;
            changed = true;
        }
        changed
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = &self.global_ctx_input {
            let raw = input.read(cx).value().to_string();
            match parse_context_tokens_input(&raw) {
                Ok(parsed) => {
                    self.draft.global_max_context_tokens = parsed;
                }
                Err(msg) => {
                    self.error = Some(msg);
                    cx.notify();
                    return;
                }
            }
        }
        if let (Some(tid), Some(input)) =
            (self.custom_tool_id.clone(), self.tool_ctx_input.as_ref())
        {
            let raw = input.read(cx).value().to_string();
            match parse_context_tokens_input(&raw) {
                Ok(Some(v)) => {
                    self.draft.per_agent_max_context_tokens.insert(tid, v);
                    self.custom_tool_id = None;
                }
                Ok(None) => {
                    self.draft.per_agent_max_context_tokens.remove(&tid);
                    self.custom_tool_id = None;
                }
                Err(msg) => {
                    self.error = Some(msg);
                    cx.notify();
                    return;
                }
            }
        }
        let normalized = normalize_policy_dto(&self.draft);
        self.error = None;
        let _ = self.tx.send(Command::SaveModelPolicy(normalized));
        cx.notify();
    }
}

impl Render for ModelPolicyPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.global_ctx_input.is_none() {
            let init_val = format_context_input_value(self.draft.global_max_context_tokens);
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("自定义，如 200K / 524288")
                    .default_value(init_val)
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let raw = state.read(cx).value().to_string();
                    match parse_context_tokens_input(&raw) {
                        Ok(parsed) => {
                            this.draft.global_max_context_tokens = parsed;
                            this.error = None;
                        }
                        Err(msg) => {
                            this.error = Some(msg);
                        }
                    }
                    cx.notify();
                }
            });
            self.global_ctx_input = Some(input);
            self._global_ctx_sub = Some(sub);
            self.sync_global_input_needed = false;
        } else if self.sync_global_input_needed
            && let Some(input) = &self.global_ctx_input
        {
            let val = format_context_input_value(self.draft.global_max_context_tokens);
            input.update(cx, |s, cx| {
                s.set_value(val, window, cx);
            });
            self.sync_global_input_needed = false;
        }

        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let dirty = normalize_policy_dto(&self.draft) != self.server_policy;

        // Global max context preset pills
        let mut global_presets = div()
            .flex()
            .items_center()
            .flex_wrap()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.surface_container_high()));
        for (idx, (label, val)) in GLOBAL_CTX_PRESETS.iter().enumerate() {
            let active = matches_context_preset(self.draft.global_max_context_tokens, *val);
            let chosen = *val;
            global_presets = global_presets.child(
                div()
                    .id(SharedString::from(format!("pol-global-ctx-{idx}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            *label,
                        )
                        .font_weight(weight(if active { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.draft.global_max_context_tokens = chosen;
                        this.error = None;
                        if let Some(input) = &this.global_ctx_input {
                            input.update(cx, |s, cx| {
                                s.set_value(format_context_input_value(chosen), window, cx);
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        let global_block = tonal_section(&p)
            .p(px(16.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        text(type_scale::BODY, p.text_primary, "全局最大上下文上限")
                            .font_weight(weight(600)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "自动将超过上限的超大上下文模型限制到该值，不会放大原本更小的模型。",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(global_presets)
                    .when_some(self.global_ctx_input.as_ref(), |d, input| {
                        d.child(div().w(px(196.)).child(Input::new(input)))
                    }),
            );

        // Per-AI-Tool overrides
        let mut tools_box = tonal_section(&p).overflow_hidden();
        for (idx, tool) in self.tools.iter().enumerate() {
            let tool_cap = self
                .draft
                .per_agent_max_context_tokens
                .get(&tool.id)
                .copied();
            let tool_effort = self
                .draft
                .per_agent_reasoning_effort
                .get(&tool.id)
                .map(String::as_str);
            let is_custom_open = self.custom_tool_id.as_deref() == Some(tool.id.as_str());
            let is_custom_val = tool_cap.is_some()
                && !TOOL_CTX_PRESETS
                    .iter()
                    .any(|(_, preset)| matches_context_preset(tool_cap, *preset));

            let effective_cap_label = match tool_cap {
                Some(v) => format!("当前上限：{}", format_context_tokens(v)),
                None => match self.draft.global_max_context_tokens {
                    Some(g) => format!("跟随全局（{}）", format_context_tokens(g)),
                    None => "跟随全局（不限制）".to_string(),
                },
            };

            let mut cap_track = div()
                .flex()
                .items_center()
                .flex_wrap()
                .p(px(2.))
                .gap(px(2.))
                .rounded_full()
                .bg(c(p.surface_container_high()));
            for (p_idx, (lbl, preset_val)) in TOOL_CTX_PRESETS.iter().enumerate() {
                let active = !is_custom_open && matches_context_preset(tool_cap, *preset_val);
                let tid = tool.id.clone();
                let val = *preset_val;
                cap_track = cap_track.child(
                    div()
                        .id(SharedString::from(format!("pol-tctx-{idx}-{p_idx}")))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container())))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container()
                                } else {
                                    p.text_secondary
                                },
                                *lbl,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            match val {
                                Some(v) => {
                                    this.draft
                                        .per_agent_max_context_tokens
                                        .insert(tid.clone(), v);
                                }
                                None => {
                                    this.draft.per_agent_max_context_tokens.remove(&tid);
                                }
                            }
                            if this.custom_tool_id.as_deref() == Some(tid.as_str()) {
                                this.custom_tool_id = None;
                            }
                            this.error = None;
                            cx.notify();
                        })),
                );
            }
            let custom_active = is_custom_open || is_custom_val;
            let custom_btn_label = if is_custom_val && let Some(v) = tool_cap {
                format!("自定义 ({})", format_context_tokens(v))
            } else {
                "自定义".to_string()
            };
            let tid_custom = tool.id.clone();
            cap_track = cap_track.child(
                div()
                    .id(SharedString::from(format!("pol-tctx-custom-{idx}")))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(custom_active, |d| d.bg(c(p.primary_container())))
                    .when(!custom_active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(
                            type_scale::SUB,
                            if custom_active {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            custom_btn_label,
                        )
                        .font_weight(weight(if custom_active { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this.custom_tool_id.as_deref() == Some(tid_custom.as_str()) {
                            this.custom_tool_id = None;
                        } else {
                            let cur = this
                                .draft
                                .per_agent_max_context_tokens
                                .get(&tid_custom)
                                .copied();
                            let input = cx.new(|cx| {
                                InputState::new(window, cx)
                                    .placeholder("如 200K / 300000")
                                    .default_value(format_context_input_value(cur))
                            });
                            input.focus_handle(cx).focus(window, cx);
                            this.tool_ctx_input = Some(input);
                            this.custom_tool_id = Some(tid_custom.clone());
                        }
                        cx.notify();
                    })),
            );

            // Reasoning effort segmented track
            let cur_effort_idx = effort_option_index(tool_effort);
            let mut effort_track = div()
                .flex()
                .items_center()
                .flex_wrap()
                .p(px(2.))
                .gap(px(2.))
                .rounded_full()
                .bg(c(p.surface_container_high()));
            for (e_idx, (lbl, eff_val)) in REASONING_EFFORT_OPTIONS.iter().enumerate() {
                let active = e_idx == cur_effort_idx;
                let tid = tool.id.clone();
                let val = *eff_val;
                effort_track = effort_track.child(
                    div()
                        .id(SharedString::from(format!("pol-teff-{idx}-{e_idx}")))
                        .h(px(26.))
                        .px(px(10.))
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container())))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container()
                                } else {
                                    p.text_secondary
                                },
                                *lbl,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            match val {
                                Some(v) => {
                                    this.draft
                                        .per_agent_reasoning_effort
                                        .insert(tid.clone(), v.to_string());
                                }
                                None => {
                                    this.draft.per_agent_reasoning_effort.remove(&tid);
                                }
                            }
                            cx.notify();
                        })),
                );
            }

            let tid_apply = tool.id.clone();
            let mut row = div()
                .flex_shrink_0()
                .px(px(16.))
                .py(px(12.))
                .when(idx > 0, |d| {
                    d.border_t_1().border_color(c(p.outline_variant()))
                })
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when(tool.detected, |d| d.child(dot(&p, Status::Ok)))
                                .child(
                                    text(type_scale::BODY, p.text_primary, tool.label.clone())
                                        .font_weight(weight(600)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.text_tertiary(),
                                    if tool.detected {
                                        "已安装"
                                    } else {
                                        "已保存覆盖"
                                    },
                                )),
                        )
                        .child(text(type_scale::SUB, p.text_secondary, effective_cap_label)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, "上下文上限"))
                        .child(cap_track),
                );

            if is_custom_open && let Some(input) = &self.tool_ctx_input {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(6.))
                        .child(div().w(px(180.)).child(Input::new(input)))
                        .child(
                            Button::new(SharedString::from(format!("pol-tctx-apply-{idx}")))
                                .label("应用")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(inp) = &this.tool_ctx_input {
                                        let raw = inp.read(cx).value().to_string();
                                        match parse_context_tokens_input(&raw) {
                                            Ok(Some(v)) => {
                                                this.draft
                                                    .per_agent_max_context_tokens
                                                    .insert(tid_apply.clone(), v);
                                                this.custom_tool_id = None;
                                                this.error = None;
                                            }
                                            Ok(None) => {
                                                this.draft
                                                    .per_agent_max_context_tokens
                                                    .remove(&tid_apply);
                                                this.custom_tool_id = None;
                                                this.error = None;
                                            }
                                            Err(msg) => {
                                                this.error = Some(msg);
                                            }
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }

            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "默认思考强度"))
                    .child(effort_track),
            );

            tools_box = tools_box.child(row);
        }

        let per_tool_content = if self.tools.is_empty() {
            tonal_section(&p).p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未安装 AI 工具插件；安装后可在此按工具单独设置上下文上限与默认思考强度",
            ))
        } else {
            tools_box
        };

        let mut wrap = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                &p,
                IconName::Settings2,
                "最大上下文长度与默认思考强度",
                None,
            ))
            .child(global_block)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "按 AI 工具单独设置",
                    ))
                    .child(per_tool_content),
            );

        if let Some(err) = &self.error {
            wrap = wrap.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(c(p.error).opacity(0.10))
                    .child(text(type_scale::SUB, p.error, err.clone())),
            );
        }

        wrap.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(
                    type_scale::SUB,
                    if dirty {
                        p.accent_text()
                    } else {
                        p.text_secondary
                    },
                    if dirty {
                        "有未保存的策略更改"
                    } else {
                        "当前策略已生效"
                    },
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .when(dirty, |d| {
                            d.child(
                                Button::new("pol-reset")
                                    .label("放弃修改")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.draft = this.server_policy.clone();
                                        this.custom_tool_id = None;
                                        this.error = None;
                                        if let Some(input) = &this.global_ctx_input {
                                            input.update(cx, |s, cx| {
                                                s.set_value(
                                                    format_context_input_value(
                                                        this.draft.global_max_context_tokens,
                                                    ),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new("pol-save")
                                .label("保存策略")
                                .primary()
                                .compact()
                                .disabled(self.error.is_some())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save(cx);
                                })),
                        ),
                ),
        )
    }
}

// =========================================================================
// Capability, Router, Search, and Provider Catalog Pure Functions
// =========================================================================

fn auth_supports_api_key(auth: &[String]) -> bool {
    auth.is_empty() || auth.iter().any(|m| m == "api_key")
}

fn login_methods(auth: &[String]) -> Vec<String> {
    auth.iter()
        .filter(|m| m.as_str() != "api_key")
        .cloned()
        .collect()
}

fn live_installed_plugins(live: &LiveMatrix) -> &[InstalledPluginRow] {
    live.local_plugins
        .as_ref()
        .map_or(&[], |lp| lp.installed.as_slice())
}

/// Resolve unified `ProviderCapabilityInfo` list (falling back to `live.providers` only when
/// extended capabilities haven't loaded yet).
fn effective_provider_capabilities(live: &LiveMatrix) -> Vec<ProviderCapabilityInfo> {
    if !live.provider_capabilities.is_empty() {
        return live.provider_capabilities.clone();
    }
    live.providers
        .iter()
        .map(|d| ProviderCapabilityInfo {
            plugin_id: d.plugin_id.clone(),
            plugin_name: d.plugin_name.clone(),
            provider_id: d.provider_id.clone(),
            name: d.name.clone(),
            auth: d.auth.clone(),
            quota_supported: d.quota_supported,
            quota_pool: d.quota_pool.clone(),
            protocols: Vec::new(),
            supports_custom_instances: d.plugin_id == "provider-std",
            default_base_url: None,
            extra_pools: Vec::new(),
        })
        .collect()
}

/// Resolve the plugin ID supporting user-defined custom upstream interfaces via
/// `ProviderCapabilityInfo.supports_custom_instances` (falling back to legacy `"provider-std"`
/// only when `provider_capabilities` is empty).
fn custom_instances_plugin_id(
    caps: &[ProviderCapabilityInfo],
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
) -> Option<String> {
    if let Some(cap) = caps.iter().find(|c| c.supports_custom_instances) {
        return Some(cap.plugin_id.clone());
    }
    if caps.is_empty()
        && (providers.iter().any(|pr| pr.plugin_id == "provider-std")
            || installed
                .iter()
                .any(|pl| pl.id == "provider-std" && (pl.active || pl.enabled)))
    {
        return Some("provider-std".to_string());
    }
    None
}

/// Determine whether a plugin ID belongs to the model provider domain (excludes MCP / Skills / Agent / Router / Protocol).
fn is_model_provider_plugin(
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_id: &str,
) -> bool {
    if plugin_id.starts_with("mcp")
        || plugin_id.starts_with("skills")
        || plugin_id.starts_with("agent")
        || plugin_id.starts_with("router")
        || plugin_id.starts_with("protocol")
    {
        return false;
    }
    if providers.iter().any(|p| p.plugin_id == plugin_id) {
        return true;
    }
    if let Some(row) = installed.iter().find(|p| p.id == plugin_id) {
        return row.slots.iter().any(|s| s == "provider");
    }
    true
}

/// Build quick-select pool options using generic `ProviderCapabilityInfo.extra_pools` and
/// `supports_custom_instances` (zero hardcoded plugin IDs when capabilities are loaded).
#[allow(dead_code)]
fn build_keypool_options(
    caps: &[ProviderCapabilityInfo],
    providers: &[ProviderDescriptorInfo],
    keypools: &[PoolStatus],
    installed: &[InstalledPluginRow],
    provider_std_settings: &Value,
) -> Vec<KeyPoolOption> {
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();
    let key_count = |plugin: &str, pool: &str| {
        keypools
            .iter()
            .find(|kp| kp.plugin == plugin && kp.pool == pool)
            .map_or(0, |kp| kp.keys.len())
    };

    let effective_caps: Vec<ProviderCapabilityInfo> = if !caps.is_empty() {
        caps.to_vec()
    } else {
        providers
            .iter()
            .map(|d| ProviderCapabilityInfo {
                plugin_id: d.plugin_id.clone(),
                plugin_name: d.plugin_name.clone(),
                provider_id: d.provider_id.clone(),
                name: d.name.clone(),
                auth: d.auth.clone(),
                quota_supported: d.quota_supported,
                quota_pool: d.quota_pool.clone(),
                supports_custom_instances: d.plugin_id == "provider-std",
                ..ProviderCapabilityInfo::default()
            })
            .collect()
    };

    for cap in &effective_caps {
        let display_name = if cap.name.trim().is_empty() {
            cap.provider_id.clone()
        } else {
            cap.name.clone()
        };
        if auth_supports_api_key(&cap.auth)
            && seen.insert((cap.plugin_id.clone(), cap.provider_id.clone()))
        {
            out.push(KeyPoolOption {
                plugin_id: cap.plugin_id.clone(),
                pool: cap.provider_id.clone(),
                label: display_name.clone(),
                key_count: key_count(&cap.plugin_id, &cap.provider_id),
                is_quota_pool: false,
            });
        }
        for extra in effective_extra_pools(cap) {
            if seen.insert((cap.plugin_id.clone(), extra.pool.clone())) {
                out.push(KeyPoolOption {
                    plugin_id: cap.plugin_id.clone(),
                    pool: extra.pool.clone(),
                    label: format!("{display_name} · {}", extra.label),
                    key_count: key_count(&cap.plugin_id, &extra.pool),
                    is_quota_pool: extra.purpose.as_deref() == Some("quota") || extra.optional,
                });
            }
        }
    }

    if let Some(custom_plugin) = custom_instances_plugin_id(caps, providers, installed) {
        for inst in crate::hub::provider_std_instances(provider_std_settings) {
            if seen.insert((custom_plugin.clone(), inst.id.clone())) {
                out.push(KeyPoolOption {
                    plugin_id: custom_plugin.clone(),
                    key_count: key_count(&custom_plugin, &inst.id),
                    pool: inst.id,
                    label: inst.label,
                    is_quota_pool: false,
                });
            }
        }
    }

    for kp in keypools {
        if !is_model_provider_plugin(providers, installed, &kp.plugin) {
            continue;
        }
        if seen.insert((kp.plugin.clone(), kp.pool.clone())) {
            out.push(KeyPoolOption {
                plugin_id: kp.plugin.clone(),
                pool: kp.pool.clone(),
                label: format!("{} / {}", kp.plugin, kp.pool),
                key_count: kp.keys.len(),
                is_quota_pool: false,
            });
        }
    }
    out
}

/// Build the route editor catalog (providers with configured keys sorted first; extra pools excluded from inference pool options).
fn build_route_catalog(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    provider_models: &[ProviderModelsEntry],
    peers: &[PeerInfo],
) -> RouteCatalog {
    let mut provider_opts = Vec::new();
    for cap in caps {
        let models_entry = provider_models
            .iter()
            .find(|e| e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id);
        let default_pool = models_entry
            .map(|e| e.pool.trim())
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| cap.provider_id.clone());

        let excluded_pools: BTreeSet<String> = caps
            .iter()
            .filter(|other| other.plugin_id == cap.plugin_id)
            .flat_map(|other| {
                let mut v = Vec::new();
                if other.provider_id != cap.provider_id {
                    v.push(other.provider_id.clone());
                }
                for ep in effective_extra_pools(other) {
                    v.push(ep.pool);
                }
                v
            })
            .collect();

        let mut pools = vec![default_pool.clone()];
        for kp in keypools {
            if kp.plugin == cap.plugin_id
                && !excluded_pools.contains(&kp.pool)
                && !pools.iter().any(|p| p == &kp.pool)
            {
                pools.push(kp.pool.clone());
            }
        }

        let has_keys = pools.iter().any(|pool_name| {
            keypools.iter().any(|kp| {
                kp.plugin == cap.plugin_id && kp.pool == *pool_name && !kp.keys.is_empty()
            })
        });
        let default_protocols = models_entry
            .map(|e| e.protocols.clone())
            .filter(|ps| !ps.is_empty())
            .or_else(|| (!cap.protocols.is_empty()).then(|| cap.protocols.clone()))
            .unwrap_or_else(|| vec!["openai".to_string()]);
        let models = models_entry
            .map(|e| {
                e.models
                    .iter()
                    .filter(|m| m.enabled)
                    .map(|m| RouteModelOption {
                        id: m.id.clone(),
                        protocols: if m.protocols.is_empty() {
                            default_protocols.clone()
                        } else {
                            m.protocols.clone()
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();

        provider_opts.push(RouteProviderOption {
            plugin_id: cap.plugin_id.clone(),
            provider_id: cap.provider_id.clone(),
            name: if cap.name.trim().is_empty() {
                cap.provider_id.clone()
            } else {
                cap.name.clone()
            },
            default_pool,
            pools,
            default_protocols,
            models,
            has_keys,
        });
    }
    provider_opts.sort_by_key(|opt| !opt.has_keys);

    let peer_opts = peers
        .iter()
        .map(|pr| RoutePeerOption {
            id: pr.id.clone(),
            name: pr.name.clone(),
            model_count: pr.model_count,
        })
        .collect();

    RouteCatalog {
        providers: provider_opts,
        peers: peer_opts,
    }
}

/// Whether only legacy `router-core` settings are populated (connected to an older daemon without
/// `/api/v1/router`), in which case saves fall back to `Command::SaveRouterSettings`.
fn is_legacy_router_only(router_config: &RouterConfigDto, router_settings: &Value) -> bool {
    router_config.routes.is_empty()
        && router_config.aliases.is_empty()
        && router_config.default_route.is_none()
        && (!router_routes_from_settings(router_settings).is_empty()
            || !router_aliases_from_settings(router_settings).is_empty()
            || router_settings
                .get("default_route")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty()))
}

fn dispatch_router_save(live: &LiveMatrix, next: RouterConfigDto) {
    if is_legacy_router_only(&live.router_config, &live.router_settings) {
        let val = router_config_to_legacy_settings(&live.router_settings, &next);
        let _ = live.tx.send(Command::SaveRouterSettings(val));
    } else {
        let _ = live.tx.send(Command::SaveRouterConfig(next));
    }
}

/// Resolve effective built-in `RouterConfigDto` (preferring `live.router_config`, falling back to
/// legacy `live.router_settings` only if `router_config` is completely empty).
fn effective_router_config(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> RouterConfigDto {
    if !router_config.routes.is_empty()
        || !router_config.aliases.is_empty()
        || router_config.default_route.is_some()
    {
        return router_config.clone();
    }
    let routes = router_routes_from_settings(router_settings)
        .into_iter()
        .map(|r| RouterRouteDto {
            name: r.name,
            strategy: r.strategy,
            allow_cross_zone_fallback: r.allow_cross_zone_fallback,
            allow_protocol_translation: true,
            auto_discovered: r.auto_discovered,
            decision: r.decision,
            candidates: r
                .candidates
                .into_iter()
                .map(|c| RouterCandidateDto {
                    id: c.id,
                    description: c.description,
                    supports_images: c.supports_images,
                    target: Some(if c.is_peer { "peer" } else { "provider" }.into()),
                    plugin: (!c.is_peer && !c.plugin.is_empty()).then_some(c.plugin),
                    provider: (!c.is_peer && !c.provider.is_empty()).then_some(c.provider),
                    pool: (!c.is_peer && !c.pool.is_empty()).then_some(c.pool),
                    peer_id: (c.is_peer && !c.peer_id.is_empty()).then_some(c.peer_id),
                    model: c.model,
                    protocol: (c.protocols.len() == 1).then(|| c.protocols[0].clone()),
                    protocols: if c.protocols.len() > 1 {
                        c.protocols
                    } else {
                        Vec::new()
                    },
                    allow_cross_zone_fallback: None,
                    allow_protocol_translation: None,
                })
                .collect(),
        })
        .collect();
    let aliases = router_aliases_from_settings(router_settings);
    let default_route = router_settings
        .get("default_route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    RouterConfigDto {
        routes,
        aliases,
        default_route,
    }
}

fn provider_matches_search(
    cap: &ProviderCapabilityInfo,
    models_entry: Option<&ProviderModelsEntry>,
    query: &str,
) -> (bool, Vec<String>) {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (true, Vec::new());
    }
    let meta_hit = cap.name.to_ascii_lowercase().contains(&q)
        || cap.provider_id.to_ascii_lowercase().contains(&q)
        || cap.plugin_id.to_ascii_lowercase().contains(&q)
        || cap.plugin_name.to_ascii_lowercase().contains(&q);
    let matched_models: Vec<String> = models_entry
        .map(|entry| {
            entry
                .models
                .iter()
                .filter(|m| {
                    m.id.to_ascii_lowercase().contains(&q)
                        || m.name.to_ascii_lowercase().contains(&q)
                })
                .map(|m| m.id.clone())
                .collect()
        })
        .unwrap_or_default();
    (meta_hit || !matched_models.is_empty(), matched_models)
}

// =========================================================================
// Two-level Provider Brand Grouping & Variant Factoring (pure data)
// =========================================================================

/// Level-2 provider plan/region variant inside a [`ProviderBrandGroup`].
#[derive(Debug, Clone)]
struct ProviderVariantRow {
    cap: ProviderCapabilityInfo,
    plan_title: String,
    region_badge: Option<String>,
    status: Status,
    key_count: usize,
    healthy_keys: usize,
    enabled_models: usize,
    total_models: usize,
    hit_models: Vec<String>,
}

/// Level-1 provider brand family aggregating related region/billing plan variants and shared
/// extra/quota credential pools.
#[derive(Debug, Clone)]
struct ProviderBrandGroup {
    key: String,
    plugin_id: String,
    title: String,
    variants: Vec<ProviderVariantRow>,
    extra_pools: Vec<KeyPoolSpec>,
    regions: Vec<String>,
    connected_variants: usize,
    total_variants: usize,
    enabled_models: usize,
    total_models: usize,
    healthy_keys: usize,
    total_keys: usize,
    status: Status,
    matched_model_count: usize,
}

fn provider_group_key(cap: &ProviderCapabilityInfo) -> String {
    if cap.supports_custom_instances || cap.plugin_id == "provider-std" {
        format!("{}::{}", cap.plugin_id, cap.provider_id)
    } else {
        cap.plugin_id.clone()
    }
}

/// Split trailing parenthetical metadata from a provider display name (supports `(...)` and `（...）`).
fn split_trailing_paren(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim();
    if let Some(rest) = trimmed.strip_suffix(')')
        && let Some((head, inner)) = rest.rsplit_once('(')
    {
        let h = head.trim();
        let i = inner.trim();
        if !h.is_empty() && !i.is_empty() {
            return (h, Some(i));
        }
    }
    if let Some(rest) = trimmed.strip_suffix('）')
        && let Some((head, inner)) = rest.rsplit_once('（')
    {
        let h = head.trim();
        let i = inner.trim();
        if !h.is_empty() && !i.is_empty() {
            return (h, Some(i));
        }
    }
    (trimmed, None)
}

fn is_raw_ascii_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let start = s.len().checked_sub(suffix.len())?;
    let tail = s.get(start..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        s.get(..start)
    } else {
        None
    }
}

fn clean_plugin_brand_name(plugin_id: &str, plugin_name: &str) -> Option<String> {
    let mut s = plugin_name.trim();
    if s.is_empty() || s.eq_ignore_ascii_case(plugin_id) {
        return None;
    }
    if let Some(rest) = strip_prefix_ci(s, "ZenPie ") {
        s = rest.trim();
    }
    for suffix in [" Provider", " Plugin", " 供应商", " 插件"] {
        if let Some(rest) = strip_suffix_ci(s, suffix) {
            s = rest.trim();
        }
    }
    if s.is_empty() || s.eq_ignore_ascii_case(plugin_id) {
        None
    } else {
        Some(s.to_string())
    }
}

fn humanize_slug(raw: &str) -> String {
    let stem = raw
        .trim()
        .strip_prefix("provider-")
        .unwrap_or_else(|| raw.trim());
    let words: Vec<String> = stem
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        raw.trim().to_string()
    } else {
        words.join(" ")
    }
}

fn longest_common_word_prefix(bases: &[&str]) -> String {
    let Some((first, rest)) = bases.split_first() else {
        return String::new();
    };
    let first_words: Vec<&str> = first.split_whitespace().collect();
    let mut matched = first_words.len();
    for other in rest {
        let other_words: Vec<&str> = other.split_whitespace().collect();
        let mut common = 0usize;
        while common < matched
            && common < other_words.len()
            && first_words[common].eq_ignore_ascii_case(other_words[common])
        {
            common += 1;
        }
        matched = common;
        if matched == 0 {
            break;
        }
    }
    first_words[..matched].join(" ")
}

/// Detect multi-brand family patterns sharing a canonical 2nd token across 2–3 distinct regional
/// prefixes (e.g., `"Zhipu GLM ..."` + `"Z.ai GLM ..."` -> `("Zhipu / Z.ai GLM", "GLM")`).
fn shared_family_title(bases: &[&str]) -> Option<(String, String)> {
    if bases.len() < 2 {
        return None;
    }
    let tokenized: Vec<Vec<&str>> = bases
        .iter()
        .map(|b| b.split_whitespace().collect())
        .collect();
    if tokenized.iter().any(|w| w.len() < 2) {
        return None;
    }
    let shared = tokenized[0][1];
    if shared.len() < 2 || !tokenized.iter().all(|w| w[1].eq_ignore_ascii_case(shared)) {
        return None;
    }
    let mut distinct_firsts: Vec<&str> = Vec::new();
    for words in &tokenized {
        let first = words[0];
        if !distinct_firsts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(first))
        {
            distinct_firsts.push(first);
        }
    }
    if (2..=3).contains(&distinct_firsts.len()) {
        Some((
            format!("{} {shared}", distinct_firsts.join(" / ")),
            shared.to_string(),
        ))
    } else {
        None
    }
}

/// Derive a clean Level-1 brand title and optional shared family token purely from metadata.
fn derive_group_title(
    plugin_id: &str,
    plugin_name: &str,
    caps: &[&ProviderCapabilityInfo],
) -> (String, Option<String>) {
    if caps.len() == 1 {
        let cap = caps[0];
        let raw = cap.name.trim();
        let display = if raw.is_empty() {
            clean_plugin_brand_name(plugin_id, plugin_name)
                .filter(|s| !is_raw_ascii_slug(s))
                .unwrap_or_else(|| humanize_slug(&cap.provider_id))
        } else {
            split_trailing_paren(raw).0.to_string()
        };
        return (display, None);
    }

    let cleaned_plugin = clean_plugin_brand_name(plugin_id, plugin_name);
    let curated_plugin = cleaned_plugin.as_deref().filter(|s| !is_raw_ascii_slug(s));
    let bases: Vec<&str> = caps
        .iter()
        .map(|c| split_trailing_paren(c.name.trim()).0)
        .filter(|s| !s.is_empty())
        .collect();

    if let Some((combined, shared_tok)) = shared_family_title(&bases) {
        if let Some(pl) = curated_plugin
            && (pl.contains('/') || !pl.is_ascii())
        {
            return (pl.to_string(), Some(shared_tok));
        }
        return (combined, Some(shared_tok));
    }

    let common_prefix = longest_common_word_prefix(&bases);
    if !common_prefix.is_empty() {
        if let Some(pl) = curated_plugin
            && (!pl.is_ascii() || pl.len() > common_prefix.len())
            && pl
                .to_ascii_lowercase()
                .contains(&common_prefix.to_ascii_lowercase())
        {
            return (pl.to_string(), None);
        }
        return (common_prefix, None);
    }

    if let Some(pl) = curated_plugin {
        return (pl.to_string(), None);
    }
    if let Some(pl) = cleaned_plugin {
        return (humanize_slug(&pl), None);
    }
    (humanize_slug(plugin_id), None)
}

fn strip_prefix_word_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(text, prefix)?;
    if rest.is_empty()
        || rest.starts_with(char::is_whitespace)
        || rest.starts_with('-')
        || rest.starts_with('·')
        || rest.starts_with(':')
        || !prefix.is_ascii()
    {
        Some(rest)
    } else {
        None
    }
}

/// Factor a Level-2 variant into concise `(plan_title, region_badge)` relative to its brand group.
fn derive_variant_labels(
    cap: &ProviderCapabilityInfo,
    group_title: &str,
    shared_family_token: Option<&str>,
    is_single_variant: bool,
) -> (String, Option<String>) {
    let raw_name = if cap.name.trim().is_empty() {
        cap.provider_id.as_str()
    } else {
        cap.name.trim()
    };
    let (base, paren) = split_trailing_paren(raw_name);
    if is_single_variant {
        return (base.to_string(), paren.map(str::to_string));
    }

    // Dual-brand family factoring (e.g., `Zhipu GLM Coding Plan (CN · BigModel)` &
    // `Z.ai GLM Coding Plan (Global)` -> `("Coding Plan", Some("CN · BigModel"))` /
    // `("Coding Plan", Some("Global · Z.ai"))`).
    if let Some(shared) = shared_family_token {
        let words: Vec<&str> = base.split_whitespace().collect();
        if words.len() >= 2 && words[1].eq_ignore_ascii_case(shared) {
            let sub_brand = words[0];
            let remainder = words[2..].join(" ");
            let region = match paren {
                Some(p) => {
                    if p.contains('·')
                        || p.to_ascii_lowercase()
                            .contains(&sub_brand.to_ascii_lowercase())
                    {
                        Some(p.to_string())
                    } else {
                        Some(format!("{p} · {sub_brand}"))
                    }
                }
                None => Some(sub_brand.to_string()),
            };
            if !remainder.is_empty() {
                return (remainder, region);
            }
            return (region.unwrap_or_else(|| base.to_string()), None);
        }
    }

    // Standard brand-prefix factoring (`ZenMux Builder Plan` -> `("Builder Plan", None)`,
    // `MiniMax (China)` -> `("China", None)`).
    if let Some(rest) = strip_prefix_word_ci(base, group_title) {
        let remainder = rest
            .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '·' | ':'))
            .trim();
        if !remainder.is_empty() {
            return (remainder.to_string(), paren.map(str::to_string));
        }
        if let Some(p) = paren {
            return (p.to_string(), None);
        }
    }

    (base.to_string(), paren.map(str::to_string))
}

fn pool_health_status(keys: &[PoolKeyStatus]) -> (Status, usize) {
    let healthy = keys.iter().filter(|k| k.health == "healthy").count();
    let has_warn = keys
        .iter()
        .any(|k| matches!(k.health.as_str(), "cooldown" | "half_open"));
    let status = if keys.is_empty() {
        Status::Idle
    } else if healthy > 0 {
        Status::Ok
    } else if has_warn {
        Status::Warn
    } else {
        Status::Error
    };
    (status, healthy)
}

fn status_sort_rank(status: Status) -> u8 {
    match status {
        Status::Ok => 0,
        Status::Warn => 1,
        Status::Error => 2,
        Status::Idle => 3,
    }
}

/// Build sorted two-level [`ProviderBrandGroup`] entries from live capabilities, keypools,
/// discovered model catalogs, `ui-decl` schemas, and quota metadata.
#[allow(clippy::too_many_arguments)]
fn build_provider_groups(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    provider_models: &[ProviderModelsEntry],
    plugin_ui_cache: &BTreeMap<String, PluginUiDescribe>,
    provider_quotas: Option<&ProviderQuotaResponse>,
    provider_std_settings: &Value,
    search_query: &str,
) -> Vec<ProviderBrandGroup> {
    let q = search_query.trim().to_ascii_lowercase();

    // Preserve deterministic grouping by group key while collecting capabilities.
    let mut bucket_order: Vec<String> = Vec::new();
    let mut buckets: BTreeMap<String, Vec<&ProviderCapabilityInfo>> = BTreeMap::new();
    for cap in caps {
        let key = provider_group_key(cap);
        if !buckets.contains_key(&key) {
            bucket_order.push(key.clone());
        }
        buckets.entry(key).or_default().push(cap);
    }

    let mut groups: Vec<ProviderBrandGroup> = Vec::new();
    for key in bucket_order {
        let Some(raw_caps) = buckets.get(&key) else {
            continue;
        };
        let Some(first_cap) = raw_caps.first() else {
            continue;
        };
        let plugin_id = first_cap.plugin_id.clone();
        let (title, shared_token) =
            derive_group_title(&plugin_id, &first_cap.plugin_name, raw_caps);
        let is_single = raw_caps.len() == 1;

        // Resolve and deduplicate plugin-wide / brand-level extra pools (including optional quota keys).
        let primary_pools = primary_pools_for_plugin(caps, &[], provider_std_settings, &plugin_id);
        let plugin_ui = plugin_ui_cache.get(&plugin_id);
        let mut extra_pools: Vec<KeyPoolSpec> = Vec::new();
        let mut seen_extra: BTreeSet<String> = BTreeSet::new();
        for cap in raw_caps {
            for spec in
                resolve_extra_pools(cap, &primary_pools, plugin_ui, provider_quotas, keypools)
            {
                if seen_extra.insert(spec.pool.clone()) {
                    extra_pools.push(spec);
                }
            }
        }

        let group_meta_hit = !q.is_empty()
            && (title.to_ascii_lowercase().contains(&q)
                || plugin_id.to_ascii_lowercase().contains(&q)
                || extra_pools.iter().any(|ep| {
                    ep.pool.to_ascii_lowercase().contains(&q)
                        || ep.label.to_ascii_lowercase().contains(&q)
                        || ep
                            .description
                            .as_deref()
                            .is_some_and(|d| d.to_ascii_lowercase().contains(&q))
                }));

        let mut variants: Vec<ProviderVariantRow> = Vec::new();
        let mut matched_models_union: BTreeSet<String> = BTreeSet::new();
        for cap in raw_caps {
            let entry = provider_models
                .iter()
                .find(|e| e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id);
            let (plan_title, region_badge) =
                derive_variant_labels(cap, &title, shared_token.as_deref(), is_single);
            let (base_hit, hit_models) = provider_matches_search(cap, entry, search_query);
            let label_hit = !q.is_empty()
                && (plan_title.to_ascii_lowercase().contains(&q)
                    || region_badge
                        .as_deref()
                        .is_some_and(|r| r.to_ascii_lowercase().contains(&q)));
            if !q.is_empty() && !group_meta_hit && !base_hit && !label_hit {
                continue;
            }
            for mid in &hit_models {
                matched_models_union.insert(mid.clone());
            }

            let keys: &[PoolKeyStatus] = keypools
                .iter()
                .find(|kp| kp.plugin == cap.plugin_id && kp.pool == cap.provider_id)
                .map_or(&[], |kp| kp.keys.as_slice());
            let (status, healthy_keys) = pool_health_status(keys);
            let total_models = entry.map_or(0, |e| e.models.len());
            let enabled_models = entry.map_or(0, |e| e.models.iter().filter(|m| m.enabled).count());

            variants.push(ProviderVariantRow {
                cap: (*cap).clone(),
                plan_title,
                region_badge,
                status,
                key_count: keys.len(),
                healthy_keys,
                enabled_models,
                total_models,
                hit_models,
            });
        }

        if variants.is_empty() {
            continue;
        }

        // Connected & healthy variants first, then deterministic region + plan title order.
        variants.sort_by(|a, b| {
            (a.key_count == 0)
                .cmp(&(b.key_count == 0))
                .then_with(|| status_sort_rank(a.status).cmp(&status_sort_rank(b.status)))
                .then_with(|| a.region_badge.cmp(&b.region_badge))
                .then_with(|| {
                    a.plan_title
                        .to_ascii_lowercase()
                        .cmp(&b.plan_title.to_ascii_lowercase())
                })
                .then_with(|| a.cap.provider_id.cmp(&b.cap.provider_id))
        });

        let mut regions: Vec<String> = Vec::new();
        for v in &variants {
            if let Some(reg) = &v.region_badge
                && !regions.iter().any(|r| r == reg)
            {
                regions.push(reg.clone());
            }
        }

        let connected_variants = variants.iter().filter(|v| v.key_count > 0).count();
        let total_variants = variants.len();
        let enabled_models: usize = variants.iter().map(|v| v.enabled_models).sum();
        let total_models: usize = variants.iter().map(|v| v.total_models).sum();
        let healthy_keys: usize = variants.iter().map(|v| v.healthy_keys).sum();
        let total_keys: usize = variants.iter().map(|v| v.key_count).sum();

        let status = if connected_variants == 0 {
            Status::Idle
        } else if variants.iter().any(|v| v.status == Status::Ok) {
            Status::Ok
        } else if variants.iter().any(|v| v.status == Status::Warn) {
            Status::Warn
        } else {
            Status::Error
        };

        groups.push(ProviderBrandGroup {
            key,
            plugin_id,
            title,
            variants,
            extra_pools,
            regions,
            connected_variants,
            total_variants,
            enabled_models,
            total_models,
            healthy_keys,
            total_keys,
            status,
            matched_model_count: matched_models_union.len(),
        });
    }

    // Connected & healthy brands first, then alphabetical by brand title.
    groups.sort_by(|a, b| {
        (a.connected_variants == 0)
            .cmp(&(b.connected_variants == 0))
            .then_with(|| status_sort_rank(a.status).cmp(&status_sort_rank(b.status)))
            .then_with(|| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            })
            .then_with(|| a.key.cmp(&b.key))
    });

    groups
}

/// Resolve the active Level-1 brand selection key, falling back cleanly to the first visible brand
/// whenever the prior selection is missing or filtered out by search.
fn resolve_selected_group_key<'a>(
    selected: Option<&'a str>,
    groups: &'a [ProviderBrandGroup],
) -> Option<&'a str> {
    if let Some(sel) = selected {
        if let Some(g) = groups.iter().find(|g| g.key == sel) {
            return Some(g.key.as_str());
        }
        if let Some(g) = groups.iter().find(|g| {
            g.plugin_id == sel
                || g.variants
                    .iter()
                    .any(|v| v.cap.provider_id == sel || v.cap.plugin_id == sel)
        }) {
            return Some(g.key.as_str());
        }
    }
    groups.first().map(|g| g.key.as_str())
}

/// Filter a brand's Level-2 variants by optional region tab index (`0` = all regions).
fn filter_group_variants_by_region(
    group: &ProviderBrandGroup,
    region_idx: usize,
) -> Vec<&ProviderVariantRow> {
    if region_idx == 0 {
        return group.variants.iter().collect();
    }
    let Some(target) = group.regions.get(region_idx - 1) else {
        return group.variants.iter().collect();
    };
    group
        .variants
        .iter()
        .filter(|v| v.region_badge.as_deref() == Some(target.as_str()))
        .collect()
}

/// Material 3 Filled Tonal compact button (`primary_container` / `on_primary_container`) for calm,
/// WCAG AA contrast-verified emphasis without loud primary-blue button spam inside lists.
fn tonal_action_button(
    id: impl Into<ElementId>,
    p: &Palette,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let hover_bg = state_layer_hover(p, true);
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(c(p.primary_container()))
        .hover(move |d| d.bg(hover_bg))
        .flex()
        .items_center()
        .justify_center()
        .child(
            text(type_scale::SUB, p.on_primary_container(), label)
                .font_weight(weight(500))
                .whitespace_nowrap(),
        )
        .on_click(on_click)
}

fn route_strategy_label(strategy: &str) -> &'static str {
    match strategy {
        "round_robin" => "轮询",
        "random" => "随机",
        _ => "顺次备用",
    }
}

fn zone_filter_label(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "局域网",
        NetworkZone::External | _ => "远程",
    }
}

fn resolve_provider_display_name(
    caps: &[ProviderCapabilityInfo],
    plugin: Option<&str>,
    provider: Option<&str>,
) -> String {
    if let (Some(pl), Some(pr)) = (plugin, provider)
        && let Some(found) = caps
            .iter()
            .find(|c| c.plugin_id == pl && c.provider_id == pr)
    {
        return if found.name.trim().is_empty() {
            found.provider_id.clone()
        } else {
            found.name.clone()
        };
    }
    if let Some(pr) = provider
        && let Some(found) = caps.iter().find(|c| c.provider_id == pr)
    {
        return if found.name.trim().is_empty() {
            found.provider_id.clone()
        } else {
            found.name.clone()
        };
    }
    provider
        .or(plugin)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("供应商")
        .to_string()
}

/// Split router routes cleanly into user-managed custom routes and auto-discovered provider routes.
fn partition_router_routes(
    routes: &[RouterRouteDto],
) -> (Vec<&RouterRouteDto>, Vec<&RouterRouteDto>) {
    let mut custom = Vec::new();
    let mut auto = Vec::new();
    for route in routes {
        if route.auto_discovered {
            auto.push(route);
        } else {
            custom.push(route);
        }
    }
    (custom, auto)
}

/// Order default-model selector candidates with custom routes first, then auto-discovered routes,
/// optionally filtered live by `query` (no hardcoded `.take(12)` truncation).
fn ordered_default_route_candidates<'a>(
    custom: &[&'a RouterRouteDto],
    auto: &[&'a RouterRouteDto],
    query: &str,
) -> Vec<(&'a RouterRouteDto, bool)> {
    let q = query.trim().to_ascii_lowercase();
    custom
        .iter()
        .map(|&r| (r, false))
        .chain(auto.iter().map(|&r| (r, true)))
        .filter(|(r, _)| {
            if q.is_empty() {
                return true;
            }
            r.name.to_ascii_lowercase().contains(&q)
                || r.candidates.iter().any(|c| {
                    c.model.to_ascii_lowercase().contains(&q)
                        || c.provider
                            .as_deref()
                            .is_some_and(|pr| pr.to_ascii_lowercase().contains(&q))
                })
        })
        .collect()
}

/// Filter auto-discovered routes by route name, upstream model ID, or provider display name.
fn filter_auto_routes<'a>(
    auto_routes: &[&'a RouterRouteDto],
    caps: &[ProviderCapabilityInfo],
    query: &str,
) -> Vec<&'a RouterRouteDto> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return auto_routes.to_vec();
    }
    auto_routes
        .iter()
        .copied()
        .filter(|r| {
            r.name.to_ascii_lowercase().contains(&q)
                || r.candidates.iter().any(|c| {
                    c.model.to_ascii_lowercase().contains(&q)
                        || c.provider
                            .as_deref()
                            .is_some_and(|pr| pr.to_ascii_lowercase().contains(&q))
                        || resolve_provider_display_name(
                            caps,
                            c.plugin.as_deref(),
                            c.provider.as_deref(),
                        )
                        .to_ascii_lowercase()
                        .contains(&q)
                })
        })
        .collect()
}

// =========================================================================
// ShellView rendering (`PageId::Providers` & `PageId::Routing`)
// =========================================================================

impl ShellView {
    /// Return the window-scoped persistent search bar view for `PageId::Providers`.
    fn provider_search_bar(&self, cx: &mut Context<Self>) -> Entity<ProviderSearchBarView> {
        if let Some(existing) = self.models_ui.borrow().provider_search_view.clone() {
            return existing;
        }
        let shell = cx.entity().downgrade();
        let created = cx.new(|_| ProviderSearchBarView {
            shell,
            input: None,
            _sub: None,
        });
        self.models_ui.borrow_mut().provider_search_view = Some(created.clone());
        created
    }

    /// Return a window-scoped persistent live search bar entity for the routing page.
    fn routing_search_bar(
        &self,
        target: RoutingSearchTarget,
        placeholder: &'static str,
        clear_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Entity<RoutingSearchBarView> {
        let existing = {
            let m = self.models_ui.borrow();
            match target {
                RoutingSearchTarget::DefaultModel => m.default_route_search_view.clone(),
                RoutingSearchTarget::AutoRoutes => m.auto_routes_search_view.clone(),
            }
        };
        if let Some(view) = existing {
            return view;
        }
        let shell = cx.entity().downgrade();
        let created = cx.new(|_| RoutingSearchBarView {
            shell,
            target,
            placeholder,
            clear_id,
            input: None,
            _sub: None,
        });
        let mut m = self.models_ui.borrow_mut();
        match target {
            RoutingSearchTarget::DefaultModel => {
                m.default_route_search_view = Some(created.clone());
            }
            RoutingSearchTarget::AutoRoutes => {
                m.auto_routes_search_view = Some(created.clone());
            }
        }
        created
    }

    /// Ensure the window-scoped `ModelPolicyPanelView` entity exists and sync live state with dirty-checked `cx.notify()`.
    fn model_policy_panel(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Entity<ModelPolicyPanelView> {
        let palette = *self.palette();
        if let Some(existing) = self.models_ui.borrow().policy_panel_view.clone() {
            existing.update(cx, |panel, cx| {
                if panel.sync_from_live(live, palette) {
                    cx.notify();
                }
            });
            return existing;
        }
        let initial_policy = normalize_policy_dto(&live.model_policy);
        let tools = collect_policy_tools(live);
        let tx = live.tx.clone();
        let created = cx.new(|_| ModelPolicyPanelView {
            tx,
            palette,
            server_policy: initial_policy.clone(),
            draft: initial_policy,
            tools,
            global_ctx_input: None,
            _global_ctx_sub: None,
            sync_global_input_needed: false,
            custom_tool_id: None,
            tool_ctx_input: None,
            error: None,
        });
        self.models_ui.borrow_mut().policy_panel_view = Some(created.clone());
        created
    }

    /// Live entry point called by `ui.rs` for `PageId::Providers` (`models_tab == 0`)
    /// and `PageId::Routing` (`models_tab == 1`).
    pub(super) fn live_models(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let is_routing = self.page == PageId::Routing || live.models_tab == 1;
        if is_routing {
            self.live_routing_page(live, cx)
        } else {
            self.live_providers_page(live, cx)
        }
    }

    // ------------------------------------------------------------------ Page 1: 模型供应商

    /// Proactively fetch `ui-decl#describe` once per active provider plugin so optional quota or
    /// management credentials declared via `FieldKind::Secret { pool }` appear automatically on
    /// the Model Providers page without needing to visit Plugins first.
    fn ensure_provider_plugin_uis_loaded(
        &self,
        live: &LiveMatrix,
        caps: &[ProviderCapabilityInfo],
    ) {
        let mut to_load: Vec<String> = Vec::new();
        {
            let mut m = self.models_ui.borrow_mut();
            for cap in caps {
                if !live.plugin_ui_cache.contains_key(&cap.plugin_id)
                    && !live.plugin_ui_loading.contains(&cap.plugin_id)
                    && !live.plugin_ui_errors.contains_key(&cap.plugin_id)
                    && m.requested_plugin_uis.insert(cap.plugin_id.clone())
                {
                    to_load.push(cap.plugin_id.clone());
                }
            }
        }
        for plugin_id in to_load {
            let _ = live.tx.send(Command::LoadPluginUi(plugin_id));
        }
    }

    fn live_providers_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let installed = live_installed_plugins(live);
        let caps = effective_provider_capabilities(live);
        self.ensure_provider_plugin_uis_loaded(live, &caps);
        let custom_plugin = custom_instances_plugin_id(&caps, &live.providers, installed);
        let refreshing = live.provider_models_refreshing;
        let palette_copy = *p;
        let reduce_motion = self.reduce_motion();

        let mut header_actions = div().flex().items_center().gap(px(8.)).child(
            Button::new("models-refresh-catalog")
                .label(if refreshing {
                    "刷新中…"
                } else {
                    "刷新模型列表"
                })
                .icon(IconName::RefreshCw)
                .outline()
                .compact()
                .disabled(refreshing)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::RefreshProviderModels {
                            plugin_id: None,
                            provider_id: None,
                            sync_routes: true,
                        });
                    }
                    cx.notify();
                })),
        );

        if let Some(target_plugin) = custom_plugin.clone() {
            let tx_std = live.tx.clone();
            header_actions = header_actions.child(
                Button::new("models-add-custom-iface")
                    .label("添加自定义接口")
                    .icon(IconName::Plus)
                    .primary()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_provider_std_instance_sheet(
                            window,
                            cx,
                            tx_std.clone(),
                            target_plugin.clone(),
                            palette_copy,
                            reduce_motion,
                            None,
                        );
                    }),
            );
        }

        let header = page_header_bar(
            p,
            "模型供应商",
            Some("按品牌分组管理平台密钥、账号登录、额度凭据与可用模型".into()),
            Some(header_actions.into_any_element()),
        );

        let search_bar = self.provider_search_bar(cx);
        let search_query = self.models_ui.borrow().provider_search_query.clone();

        let zone_tabs = vec![
            "全部".to_string(),
            "本机".to_string(),
            "局域网".to_string(),
            "远程".to_string(),
        ];
        let zone_ctrl = self.segmented(
            "models-zone-filter",
            &zone_tabs,
            self.zone_filter,
            |this, idx, _, _| {
                this.zone_filter = idx;
            },
            cx,
        );

        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(12.))
            .child(search_bar)
            .child(zone_ctrl);

        let body = self.providers_body(live, &caps, custom_plugin.as_deref(), &search_query, cx);

        self.padded()
            .gap(px(14.))
            .child(header)
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    fn providers_body(
        &self,
        live: &LiveMatrix,
        caps: &[ProviderCapabilityInfo],
        custom_plugin: Option<&str>,
        search_query: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let selected_zone = match self.zone_filter {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };
        let show_local = selected_zone.is_none() || selected_zone == Some(NetworkZone::Local);
        let mut list = scroll_column("live-models-scroll").gap(px(18.));

        let all_groups = if show_local && !caps.is_empty() {
            build_provider_groups(
                caps,
                &live.keypools,
                &live.provider_models.providers,
                &live.plugin_ui_cache,
                live.provider_quotas.as_ref(),
                &live.provider_std_settings,
                "",
            )
        } else {
            Vec::new()
        };

        // Compact tabular-numerals overview strip (no card cages)
        if show_local && !caps.is_empty() {
            let connected_brands = all_groups
                .iter()
                .filter(|g| g.connected_variants > 0)
                .count();
            let configured_plans = caps
                .iter()
                .filter(|cap| {
                    live.keypools.iter().any(|kp| {
                        kp.plugin == cap.plugin_id
                            && kp.pool == cap.provider_id
                            && !kp.keys.is_empty()
                    })
                })
                .count();
            let total_models: usize = live
                .provider_models
                .providers
                .iter()
                .map(|e| e.models.len())
                .sum();
            let enabled_models: usize = live
                .provider_models
                .providers
                .iter()
                .map(|e| e.models.iter().filter(|m| m.enabled).count())
                .sum();
            let healthy_keys: usize = live
                .keypools
                .iter()
                .filter(|kp| {
                    is_model_provider_plugin(
                        &live.providers,
                        live_installed_plugins(live),
                        &kp.plugin,
                    )
                })
                .flat_map(|kp| kp.keys.iter())
                .filter(|k| k.health == "healthy")
                .count();

            let brand_note = if all_groups.len() < caps.len() {
                format!("已配置 {configured_plans} / {} 个接入方案", caps.len())
            } else {
                "已配置密钥或登录的供应商".to_string()
            };

            let stat_cell = |idx: usize, label: &str, value: String, note: String| {
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(idx > 0, |d| {
                        d.border_l_1().border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::SUB, p.text_secondary, label.to_string()))
                    .child(metric_text(p.text_primary, value))
                    .child(text(type_scale::SUB, p.text_tertiary(), note))
            };

            list = list.child(
                tonal_section(p).py(px(12.)).child(
                    div()
                        .flex()
                        .items_center()
                        .child(stat_cell(
                            0,
                            if all_groups.len() < caps.len() {
                                "已接入品牌"
                            } else {
                                "已接入供应商"
                            },
                            format!("{connected_brands} / {}", all_groups.len()),
                            brand_note,
                        ))
                        .child(stat_cell(
                            1,
                            "已启用模型",
                            if total_models > 0 {
                                format!("{enabled_models} / {total_models}")
                            } else {
                                "0".into()
                            },
                            "仅已开启模型对 AI 工具可见".into(),
                        ))
                        .child(stat_cell(
                            2,
                            "可用 API 密钥",
                            healthy_keys.to_string(),
                            if self.hide_accounts() {
                                "隐私模式已开启".into()
                            } else {
                                "均在本地加密保存".into()
                            },
                        )),
                ),
            );
        }

        // Remote peers matching zone filter
        if !live.peers.is_empty() {
            let matching_peers: Vec<&PeerInfo> = live
                .peers
                .iter()
                .filter(|pr| selected_zone.is_none() || selected_zone == Some(pr.zone))
                .filter(|pr| {
                    let q = search_query.trim().to_ascii_lowercase();
                    q.is_empty()
                        || pr.name.to_ascii_lowercase().contains(&q)
                        || pr.id.to_ascii_lowercase().contains(&q)
                })
                .collect();
            if !matching_peers.is_empty() {
                let mut peer_box = tonal_section(p).overflow_hidden();
                for (idx, pr) in matching_peers.iter().enumerate() {
                    let st = match pr.health {
                        PeerHealth::Online => Status::Ok,
                        PeerHealth::Degraded => Status::Warn,
                        PeerHealth::Unreachable | _ => Status::Error,
                    };
                    let hover_bg = state_layer_hover(p, false);
                    peer_box = peer_box.child(
                        div()
                            .min_h(px(56.))
                            .px(px(16.))
                            .py(px(10.))
                            .when(idx > 0, |d| {
                                d.border_t_1().border_color(c(p.outline_variant()))
                            })
                            .hover(move |d| d.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(dot(p, st))
                                    .child(
                                        text(type_scale::BODY, p.text_primary, pr.name.clone())
                                            .font_weight(weight(500)),
                                    )
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        zone_filter_label(pr.zone),
                                    )),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("{} 个模型", pr.model_count),
                            )),
                    );
                }
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(section_heading(
                            p,
                            IconName::Globe,
                            format!("共享节点模型（{}）", matching_peers.len()),
                            None,
                        ))
                        .child(peer_box),
                );
            }
        }

        if !show_local {
            if live.peers.iter().all(|pr| selected_zone != Some(pr.zone)) {
                list = list.child(empty_state_card(
                    p,
                    IconName::Globe,
                    "当前网络区域暂无共享节点",
                    "切换到「全部」或「本机」查看本机模型供应商。",
                    None,
                ));
            }
            return list.into_any_element();
        }

        let installed_rows = live_installed_plugins(live);
        let installed_provider_plugins: Vec<&InstalledPluginRow> = installed_rows
            .iter()
            .filter(|pl| pl.slots.iter().any(|sl| sl == "provider"))
            .collect();
        let has_model_pools = live
            .keypools
            .iter()
            .any(|kp| is_model_provider_plugin(&live.providers, installed_rows, &kp.plugin));

        if caps.is_empty() && !has_model_pools && installed_provider_plugins.is_empty() {
            list = list.child(empty_state_card(
                p,
                IconName::Cpu,
                "尚未安装任何模型供应商",
                "前往「插件管理」安装任意模型供应商插件，配置密钥后即可接入所有 AI 工具。",
                Some(
                    Button::new("models-go-plugins")
                        .label("前往插件市场")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_plugins_tab(PluginTab::Catalog, cx);
                        }))
                        .into_any_element(),
                ),
            ));
            return list.into_any_element();
        }

        // 1. Two-level Brand Family Master-Detail Workspace
        let mut owned_pools: BTreeSet<(String, String)> = BTreeSet::new();
        for cap in caps {
            owned_pools.insert((cap.plugin_id.clone(), cap.provider_id.clone()));
            for extra in effective_extra_pools(cap) {
                owned_pools.insert((cap.plugin_id.clone(), extra.pool));
            }
        }
        for group in &all_groups {
            for extra in &group.extra_pools {
                owned_pools.insert((group.plugin_id.clone(), extra.pool.clone()));
            }
        }

        let visible_groups = if search_query.trim().is_empty() {
            all_groups
        } else {
            build_provider_groups(
                caps,
                &live.keypools,
                &live.provider_models.providers,
                &live.plugin_ui_cache,
                live.provider_quotas.as_ref(),
                &live.provider_std_settings,
                search_query,
            )
        };

        if !caps.is_empty() {
            if visible_groups.is_empty() {
                list = list.child(empty_state_card(
                    p,
                    IconName::Search,
                    "未找到匹配的供应商或模型",
                    "请尝试缩短搜索关键词，或清空搜索框查看全部供应商。",
                    None,
                ));
            } else {
                let saved_sel = cx
                    .try_global::<ModelsUiGlobal>()
                    .and_then(|g| g.selected_provider_group.clone());
                let active_key = resolve_selected_group_key(saved_sel.as_deref(), &visible_groups)
                    .unwrap_or_default()
                    .to_string();

                let left_rail =
                    self.provider_brand_rail(&visible_groups, &active_key, search_query, cx);
                let right_detail = visible_groups
                    .iter()
                    .find(|g| g.key == active_key)
                    .map(|g| self.provider_brand_detail(live, g, cx));

                list = list.child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(16.))
                        .child(left_rail)
                        .when_some(right_detail, |d, detail| d.child(detail)),
                );
            }
        }

        // 2. Custom upstream interfaces (capability-driven via `supports_custom_instances`)
        if let Some(custom_pid) = custom_plugin {
            let q = search_query.trim().to_ascii_lowercase();
            // 桌面端代写的内置实例已在上面的供应商列表里，这里只列用户自己加的中转
            let matching_instances: Vec<crate::hub::ProviderStdInstance> =
                crate::hub::provider_std_instances(&live.provider_std_settings)
                    .into_iter()
                    .filter(|inst| !inst.is_builtin_default())
                    .filter(|inst| {
                        q.is_empty()
                            || inst.id.to_ascii_lowercase().contains(&q)
                            || inst.label.to_ascii_lowercase().contains(&q)
                            || inst.base_url.to_ascii_lowercase().contains(&q)
                    })
                    .collect();

            if !matching_instances.is_empty() {
                let mut inst_box = tonal_section(p).overflow_hidden();
                let hover_bg = state_layer_hover(p, false);
                let palette_copy = *p;
                let reduce_motion = self.reduce_motion();
                let instance_count = matching_instances.len();
                for (idx, inst) in matching_instances.into_iter().enumerate() {
                    let crate::hub::ProviderStdInstance {
                        id,
                        label,
                        protocol: proto,
                        base_url,
                    } = inst;
                    owned_pools.insert((custom_pid.to_string(), id.clone()));
                    let key_count = live
                        .keypools
                        .iter()
                        .find(|kp| kp.plugin == custom_pid && kp.pool == id)
                        .map_or(0, |kp| kp.keys.len());

                    let tx_keys = live.tx.clone();
                    let tx_edit = live.tx.clone();
                    let tx_del = live.tx.clone();
                    let shell_entity = cx.entity().clone();
                    let custom_cap = ProviderCapabilityInfo {
                        plugin_id: custom_pid.to_string(),
                        provider_id: id.clone(),
                        name: label.clone(),
                        auth: vec!["api_key".into()],
                        protocols: vec![proto.clone()],
                        supports_custom_instances: true,
                        default_base_url: (!base_url.is_empty()).then(|| base_url.clone()),
                        ..ProviderCapabilityInfo::default()
                    };
                    let tuple = (id.clone(), label.clone(), proto.clone(), base_url.clone());
                    let id_del = id.clone();
                    let id_del_confirm = id.clone();
                    let pid_for_edit = custom_pid.to_string();
                    let pid_for_del = custom_pid.to_string();
                    let confirming_del = self
                        .models_ui
                        .borrow()
                        .pending_delete_std_instance
                        .as_deref()
                        == Some(id.as_str());
                    let meta_line = format!(
                        "{} · {} · {}",
                        format_protocols_line(&[proto]),
                        if key_count > 0 {
                            format!("{key_count} 把 API 密钥")
                        } else {
                            "未添加密钥".to_string()
                        },
                        base_url
                    );

                    inst_box = inst_box.child(
                        div()
                            .min_h(px(58.))
                            .px(px(16.))
                            .py(px(10.))
                            .when(idx > 0, |d| {
                                d.border_t_1().border_color(c(p.outline_variant()))
                            })
                            .hover(move |d| d.bg(hover_bg))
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
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(dot(
                                                p,
                                                if key_count > 0 {
                                                    Status::Ok
                                                } else {
                                                    Status::Idle
                                                },
                                            ))
                                            .child(
                                                text(type_scale::BODY, p.text_primary, label)
                                                    .font_weight(weight(600)),
                                            ),
                                    )
                                    .child(
                                        text(type_scale::SUB, p.text_secondary, meta_line)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "custom-iface-keys-{idx}"
                                        )))
                                        .label("管理密钥")
                                        .outline()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_provider_keys_sheet(
                                                window,
                                                cx,
                                                tx_keys.clone(),
                                                shell_entity.clone(),
                                                custom_cap.clone(),
                                            );
                                        }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("std-edit-{idx}")))
                                            .label("编辑")
                                            .ghost()
                                            .compact()
                                            .on_click(move |_, window, cx| {
                                                open_provider_std_instance_sheet(
                                                    window,
                                                    cx,
                                                    tx_edit.clone(),
                                                    pid_for_edit.clone(),
                                                    palette_copy,
                                                    reduce_motion,
                                                    Some(tuple.clone()),
                                                );
                                            }),
                                    )
                                    .when(!confirming_del, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "std-del-{idx}"
                                            )))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.models_ui
                                                    .borrow_mut()
                                                    .pending_delete_std_instance =
                                                    Some(id_del.clone());
                                                cx.notify();
                                            })),
                                        )
                                    })
                                    .when(confirming_del, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "std-del-confirm-{idx}"
                                            )))
                                            .label("确认删除")
                                            .danger()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.models_ui
                                                    .borrow_mut()
                                                    .pending_delete_std_instance = None;
                                                let (reply, mut rx) =
                                                    tokio::sync::mpsc::unbounded_channel();
                                                if tx_del
                                                    .send(Command::Hub {
                                                        request: Box::new(
                                                            crate::hub::Request::DeleteProviderStdInstance {
                                                                plugin_id: pid_for_del.clone(),
                                                                id: id_del_confirm.clone(),
                                                            },
                                                        ),
                                                        reply,
                                                    })
                                                    .is_err()
                                                {
                                                    if let Some(live) = &mut this.live {
                                                        live.status = Status::Error;
                                                        live.message = Some(
                                                            "删除自定义接口失败：本地服务连接已关闭"
                                                                .into(),
                                                        );
                                                    }
                                                    cx.notify();
                                                    return;
                                                }
                                                cx.spawn(async move |this, cx| {
                                                    while let Some((done, res)) = rx.recv().await {
                                                        if let Err(err) = res {
                                                            let _ = this.update(cx, |this, cx| {
                                                                if let Some(live) = &mut this.live {
                                                                    live.status = Status::Error;
                                                                    live.message = Some(format!(
                                                                        "删除自定义接口失败：{err}"
                                                                    ));
                                                                }
                                                                cx.notify();
                                                            });
                                                        }
                                                        if done {
                                                            break;
                                                        }
                                                    }
                                                })
                                                .detach();
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "std-del-cancel-{idx}"
                                            )))
                                            .label("取消")
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.models_ui
                                                    .borrow_mut()
                                                    .pending_delete_std_instance = None;
                                                cx.notify();
                                            })),
                                        )
                                    }),
                            ),
                    );
                }

                list = list.child(section_divider(p)).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(section_heading(
                            p,
                            IconName::Globe,
                            format!("自定义接口（{}）", instance_count),
                            None,
                        ))
                        .child(inst_box),
                );
            }
        }

        // 3. Truly standalone model pools not owned by any active provider's primary or extra_pools
        let extra_standalone: Vec<&PoolStatus> = live
            .keypools
            .iter()
            .filter(|kp| {
                !owned_pools.contains(&(kp.plugin.clone(), kp.pool.clone()))
                    && is_model_provider_plugin(&live.providers, installed_rows, &kp.plugin)
            })
            .collect();
        if !extra_standalone.is_empty() {
            let mut standalone_box = tonal_section(p).overflow_hidden();
            for (idx, pool) in extra_standalone.iter().enumerate() {
                standalone_box =
                    standalone_box.child(self.standalone_pool_row(live, pool, idx, cx));
            }
            list = list.child(section_divider(p)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_heading(p, IconName::Cpu, "其他已保存密钥", None))
                    .child(standalone_box),
            );
        }

        // 4. Installed-but-inactive provider plugins (in-place activation)
        let inactive_providers: Vec<&InstalledPluginRow> = installed_provider_plugins
            .into_iter()
            .filter(|pl| !pl.active && !caps.iter().any(|c| c.plugin_id == pl.id))
            .collect();
        if !inactive_providers.is_empty() {
            let hover_bg = state_layer_hover(p, false);
            let mut inactive_box = tonal_section(p).overflow_hidden();
            for (idx, pl) in inactive_providers.iter().enumerate() {
                let needs_confirm = !pl.pending_reasons.is_empty();
                let pid = pl.id.clone();
                let host = pl.host;
                let sha = pl.sha256.clone();
                let action_btn = if needs_confirm && let Some(expected_sha256) = sha {
                    Button::new(SharedString::from(format!("models-confirm-prov-{}", pl.id)))
                        .label("确认并启用")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::ConfirmPlugin {
                                    id: pid.clone(),
                                    host,
                                    expected_sha256: expected_sha256.clone(),
                                });
                            }
                            cx.notify();
                        }))
                } else {
                    Button::new(SharedString::from(format!("models-enable-prov-{}", pl.id)))
                        .label("启用")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SetPluginEnabled {
                                    id: pid.clone(),
                                    host,
                                    enabled: true,
                                });
                            }
                            cx.notify();
                        }))
                };
                inactive_box = inactive_box.child(
                    div()
                        .min_h(px(56.))
                        .px(px(16.))
                        .py(px(10.))
                        .when(idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .hover(move |d| d.bg(hover_bg))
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
                                    text(
                                        type_scale::BODY,
                                        p.text_primary,
                                        if pl.name.trim().is_empty() {
                                            pl.id.clone()
                                        } else {
                                            pl.name.clone()
                                        },
                                    )
                                    .font_weight(weight(500)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    if needs_confirm {
                                        p.warn
                                    } else {
                                        p.text_secondary
                                    },
                                    if needs_confirm {
                                        format!("待确认信任 · v{}", pl.version)
                                    } else {
                                        format!("未启用 · v{}", pl.version)
                                    },
                                )),
                        )
                        .child(action_btn),
                );
            }
            list = list.child(section_divider(p)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(section_heading(
                        p,
                        IconName::Cpu,
                        format!("尚未启用的供应商插件（{}）", inactive_providers.len()),
                        Some(
                            Button::new("models-goto-plugins-list")
                                .label("前往插件管理")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_plugins_tab(PluginTab::Provider, cx);
                                }))
                                .into_any_element(),
                        ),
                    ))
                    .child(inactive_box),
            );
        }

        list.into_any_element()
    }

    /// Level-1 left brand rail (`272px`) listing grouped provider families with status dots,
    /// aggregate plan/model summaries, and Material 3 active pill selection.
    fn provider_brand_rail(
        &self,
        groups: &[ProviderBrandGroup],
        active_key: &str,
        search_query: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let is_searching = !search_query.trim().is_empty();

        let mut rail_box = tonal_section(p).p(px(6.)).gap(px(4.));
        for (idx, group) in groups.iter().enumerate() {
            let selected = group.key == active_key;
            let key_click = group.key.clone();
            let title_fg = if selected {
                p.on_primary_container()
            } else {
                p.text_primary
            };
            let sub_fg = if selected {
                p.on_primary_container()
            } else {
                p.text_secondary
            };

            let sub_line = if group.connected_variants > 0 {
                if group.total_models > 0 {
                    format!(
                        "已启用 {}/{} 模型 · {} 密钥",
                        group.enabled_models, group.total_models, group.total_keys
                    )
                } else {
                    format!("已接入 · {} 把密钥", group.total_keys)
                }
            } else if group.total_variants > 1 {
                format!("未配置 · {} 个接入方案", group.total_variants)
            } else {
                "未配置密钥".to_string()
            };

            let plan_badge = (group.total_variants > 1)
                .then(|| format!("{}/{}", group.connected_variants, group.total_variants));
            let badge_fg = if selected {
                p.on_primary_container()
            } else if group.connected_variants > 0 {
                status_color(p, group.status)
            } else {
                p.text_tertiary()
            };

            let search_note = (is_searching && group.matched_model_count > 0)
                .then(|| format!("匹配 {} 个模型", group.matched_model_count));

            rail_box = rail_box.child(
                div()
                    .id(SharedString::from(format!("prov-brand-{idx}")))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c(p.primary_container())))
                    .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(dot(p, group.status))
                                    .child(
                                        text(type_scale::BODY, title_fg, group.title.clone())
                                            .font_weight(weight(if selected { 600 } else { 500 }))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .when_some(plan_badge, |d, badge| {
                                        d.child(
                                            div()
                                                .text_size(scaled_rem(12.))
                                                .font_weight(weight(600))
                                                .line_height(scaled_rem(16.))
                                                .text_color(c(badge_fg))
                                                .whitespace_nowrap()
                                                .child(badge),
                                        )
                                    })
                                    .child(
                                        Icon::new(IconName::ChevronRight).size(px(13.)).text_color(
                                            c(if selected {
                                                p.on_primary_container()
                                            } else {
                                                p.text_tertiary()
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div().pl(px(15.)).child(
                            text(type_scale::SUB, sub_fg, sub_line)
                                .when(selected, |d| d.opacity(0.86))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                    .when_some(search_note, |d, note| {
                        d.child(
                            div().pl(px(15.)).child(
                                text(
                                    type_scale::SUB,
                                    if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.accent_text()
                                    },
                                    note,
                                )
                                .font_weight(weight(500)),
                            ),
                        )
                    })
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        if !cx.has_global::<ModelsUiGlobal>() {
                            cx.set_global(ModelsUiGlobal::default());
                        }
                        cx.global_mut::<ModelsUiGlobal>().selected_provider_group =
                            Some(key_click.clone());
                        cx.notify();
                    })),
            );
        }

        div()
            .w(px(272.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("供应商分组（{}）", groups.len()),
                        )
                        .font_weight(weight(500)),
                    )
                    .when(is_searching, |d| {
                        d.child(text(type_scale::SUB, p.accent_text(), "搜索筛选中"))
                    }),
            )
            .child(rail_box)
    }

    /// Level-2 right brand detail workspace: brand header, optional multi-region filter pills,
    /// cleanly aligned plan/region rows, and dedicated optional quota/extra-credential section.
    fn provider_brand_detail(
        &self,
        live: &LiveMatrix,
        group: &ProviderBrandGroup,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let refreshing = live.provider_models_refreshing;
        let hover_bg = state_layer_hover(p, false);

        let group_status_label = match group.status {
            Status::Ok if group.total_variants > 1 => {
                format!(
                    "已接入 {} / {}",
                    group.connected_variants, group.total_variants
                )
            }
            Status::Ok => "已接入".to_string(),
            Status::Warn => "冷却中".to_string(),
            Status::Error => "密钥异常".to_string(),
            Status::Idle => "未配置".to_string(),
        };

        // Aggregate supported protocol labels across variants in this brand.
        let mut all_protocols: Vec<String> = Vec::new();
        for v in &group.variants {
            for pr in &v.cap.protocols {
                if !all_protocols.iter().any(|x| x.eq_ignore_ascii_case(pr)) {
                    all_protocols.push(pr.clone());
                }
            }
        }
        let mut summary_parts: Vec<String> = Vec::new();
        if group.total_variants > 1 {
            summary_parts.push(format!("{} 个区域与计费方案", group.total_variants));
        }
        if group.total_models > 0 {
            summary_parts.push(format!(
                "已启用 {} / {} 个模型",
                group.enabled_models, group.total_models
            ));
        }
        if group.total_keys > 0 {
            summary_parts.push(if group.healthy_keys == group.total_keys {
                format!("{} 把可用密钥", group.total_keys)
            } else {
                format!("{} 把密钥（{} 正常）", group.total_keys, group.healthy_keys)
            });
        } else {
            summary_parts.push("尚未配置密钥".to_string());
        }
        if !all_protocols.is_empty() {
            summary_parts.push(format!("协议 {}", format_protocols_line(&all_protocols)));
        }

        let plugin_for_refresh = group.plugin_id.clone();
        let brand_header = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(scaled_rem(17.))
                                    .font_weight(weight(600))
                                    .line_height(scaled_rem(24.))
                                    .text_color(c(p.text_primary))
                                    .child(group.title.clone()),
                            )
                            .child(status_pill(p, group.status, group_status_label)),
                    )
                    .when(group.connected_variants > 0, |d| {
                        d.child(
                            Button::new(SharedString::from(format!(
                                "prov-brand-refresh-{}",
                                group.key
                            )))
                            .label(if refreshing {
                                "刷新中…"
                            } else {
                                "刷新模型"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(refreshing)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::RefreshProviderModels {
                                            plugin_id: Some(plugin_for_refresh.clone()),
                                            provider_id: None,
                                            sync_routes: true,
                                        });
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    }),
            )
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                summary_parts.join(" · "),
            ));

        // Optional multi-region filter bar (shown only for multi-region brands with 3+ variants).
        let show_region_filter = group.regions.len() >= 2 && group.variants.len() >= 3;
        let active_region_idx = if show_region_filter {
            cx.try_global::<ModelsUiGlobal>()
                .and_then(|g| g.selected_region_filter.get(&group.key).copied())
                .filter(|&idx| idx <= group.regions.len())
                .unwrap_or(0)
        } else {
            0
        };

        let region_bar = show_region_filter.then(|| {
            let mut track = div()
                .flex()
                .items_center()
                .flex_wrap()
                .p(px(3.))
                .gap(px(2.))
                .rounded_full()
                .bg(c(p.surface_container_high()));
            let mut tab_labels: Vec<String> = vec![format!("全部（{}）", group.variants.len())];
            for reg in &group.regions {
                let count = group
                    .variants
                    .iter()
                    .filter(|v| v.region_badge.as_deref() == Some(reg.as_str()))
                    .count();
                tab_labels.push(format!("{reg}（{count}）"));
            }
            for (r_idx, lbl) in tab_labels.into_iter().enumerate() {
                let active = r_idx == active_region_idx;
                let gkey = group.key.clone();
                track = track.child(
                    div()
                        .id(SharedString::from(format!(
                            "prov-reg-{}-{r_idx}",
                            group.key
                        )))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .when(active, |d| d.bg(c(p.primary_container())))
                        .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container()
                                } else {
                                    p.text_secondary
                                },
                                lbl,
                            )
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            if !cx.has_global::<ModelsUiGlobal>() {
                                cx.set_global(ModelsUiGlobal::default());
                            }
                            cx.global_mut::<ModelsUiGlobal>()
                                .selected_region_filter
                                .insert(gkey.clone(), r_idx);
                            cx.notify();
                        })),
                );
            }
            div().flex().child(track)
        });

        // Level-2 plans container (single tonal surface, 1px hairline dividers, zero card-in-card).
        let displayed_variants = filter_group_variants_by_region(group, active_region_idx);
        let mut plans_box = tonal_section(p).overflow_hidden();
        for (row_idx, variant) in displayed_variants.iter().enumerate() {
            let pool = live.keypools.iter().find(|kp| {
                kp.plugin == variant.cap.plugin_id && kp.pool == variant.cap.provider_id
            });
            let models_entry = live.provider_models.providers.iter().find(|e| {
                e.plugin_id == variant.cap.plugin_id && e.provider_id == variant.cap.provider_id
            });
            plans_box = plans_box.child(self.provider_variant_row(
                live,
                variant,
                pool,
                models_entry,
                row_idx,
                cx,
            ));
        }

        // Optional extra / quota credentials section (generic for ZenMux and any future plugin).
        let extra_section = (!group.extra_pools.is_empty()).then(|| {
            let anchor_cap = group
                .variants
                .first()
                .map(|v| v.cap.clone())
                .unwrap_or_default();
            self.provider_extra_pools_section(
                live,
                &group.plugin_id,
                &anchor_cap,
                &group.extra_pools,
                cx,
            )
        });

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(brand_header)
            .when_some(region_bar, |d, bar| d.child(bar))
            .child(plans_box)
            .when_some(extra_section, |d, sec| d.child(sec))
    }

    /// Level-2 plan/region row with strict status-pill and unified M3 button hierarchy alignment.
    fn provider_variant_row(
        &self,
        live: &LiveMatrix,
        variant: &ProviderVariantRow,
        pool: Option<&PoolStatus>,
        models_entry: Option<&ProviderModelsEntry>,
        row_idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let cap = &variant.cap;
        let keys: &[PoolKeyStatus] = pool.map_or(&[], |kp| kp.keys.as_slice());
        let configured = !keys.is_empty();
        let status = variant.status;
        let status_label = match status {
            Status::Ok => "已接入",
            Status::Warn => "冷却中",
            Status::Error => "密钥异常",
            Status::Idle => "未配置",
        };

        let display_name = if cap.name.trim().is_empty() {
            cap.provider_id.clone()
        } else {
            cap.name.clone()
        };

        let oauth_methods = login_methods(&cap.auth);
        let supports_key = auth_supports_api_key(&cap.auth);
        let has_models = models_entry.is_some_and(|e| !e.models.is_empty());

        let meta_line = if configured {
            let model_part = match models_entry {
                Some(entry) if !entry.models.is_empty() => {
                    let enabled = entry.models.iter().filter(|m| m.enabled).count();
                    format!("已启用 {enabled} / {} 个模型", entry.models.len())
                }
                Some(entry) if entry.status == ProviderModelFetchStatus::Error => {
                    "模型列表拉取失败".to_string()
                }
                Some(entry) if entry.status == ProviderModelFetchStatus::Unsupported => {
                    "手动指定模型".to_string()
                }
                _ => "尚未获取模型列表".to_string(),
            };
            let key_part = if variant.healthy_keys == keys.len() {
                format!("{} 把 API 密钥", keys.len())
            } else {
                format!(
                    "{} 把 API 密钥（{} 正常）",
                    keys.len(),
                    variant.healthy_keys
                )
            };
            format!("{model_part} · {key_part}")
        } else if !oauth_methods.is_empty() && supports_key {
            "支持账号登录或 API 密钥 · 配置后自动获取模型".to_string()
        } else if !oauth_methods.is_empty() {
            "支持账号登录授权 · 登录后自动获取模型".to_string()
        } else {
            "配置 API 密钥后自动获取模型".to_string()
        };

        let search_hit_line = if !variant.hit_models.is_empty() {
            let preview: Vec<&str> = variant
                .hit_models
                .iter()
                .take(3)
                .map(String::as_str)
                .collect();
            let suffix = if variant.hit_models.len() > 3 {
                format!(" 等 {} 个模型", variant.hit_models.len())
            } else {
                String::new()
            };
            Some(format!("匹配模型：{}{suffix}", preview.join("、")))
        } else {
            None
        };

        let shell_for_keys = cx.entity().clone();
        let shell_for_models = cx.entity().clone();
        let tx_keys = live.tx.clone();
        let tx_models = live.tx.clone();
        let tx_login = live.tx.clone();
        let cap_for_keys = cap.clone();
        let cap_for_models = cap.clone();
        let entry_for_models = models_entry.cloned();

        // Unified M3 button hierarchy:
        // - Zero random solid primary-blue jumps across rows;
        // - `账号登录` (when supported): tonal only on unconfigured OAuth-only plans, else outline;
        // - `管理模型`: outline when connected or models exist, ghost when unconfigured & empty;
        // - `管理密钥`: M3 Filled Tonal when unconfigured & API-key capable, outline when connected.
        let mut actions = div().flex_none().flex().items_center().gap(px(8.));

        if !oauth_methods.is_empty() {
            let pl = cap.plugin_id.clone();
            let pr = cap.provider_id.clone();
            let name = display_name.clone();
            let login_id = SharedString::from(format!(
                "prov-login-{}-{}-{row_idx}",
                cap.plugin_id, cap.provider_id
            ));
            if !configured && !supports_key {
                actions = actions.child(tonal_action_button(
                    login_id,
                    p,
                    "账号登录",
                    move |_, window, cx| {
                        open_provider_login_sheet(
                            window,
                            cx,
                            tx_login.clone(),
                            pl.clone(),
                            pr.clone(),
                            name.clone(),
                            oauth_methods.clone(),
                        );
                    },
                ));
            } else {
                actions = actions.child(
                    Button::new(login_id)
                        .label("账号登录")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_provider_login_sheet(
                                window,
                                cx,
                                tx_login.clone(),
                                pl.clone(),
                                pr.clone(),
                                name.clone(),
                                oauth_methods.clone(),
                            );
                        }),
                );
            }
        }

        let models_btn_id = SharedString::from(format!(
            "prov-models-{}-{}-{row_idx}",
            cap.plugin_id, cap.provider_id
        ));
        actions = actions.child(
            Button::new(models_btn_id)
                .label("管理模型")
                .when(configured || has_models, |b| b.outline())
                .when(!configured && !has_models, |b| b.ghost())
                .compact()
                .on_click(move |_, window, cx| {
                    open_provider_models_sheet(
                        window,
                        cx,
                        tx_models.clone(),
                        shell_for_models.clone(),
                        cap_for_models.clone(),
                        entry_for_models.clone(),
                    );
                }),
        );

        let keys_btn_id = SharedString::from(format!(
            "prov-keys-{}-{}-{row_idx}",
            cap.plugin_id, cap.provider_id
        ));
        if !configured && supports_key {
            actions = actions.child(tonal_action_button(
                keys_btn_id,
                p,
                "管理密钥",
                move |_, window, cx| {
                    open_provider_keys_sheet(
                        window,
                        cx,
                        tx_keys.clone(),
                        shell_for_keys.clone(),
                        cap_for_keys.clone(),
                    );
                },
            ));
        } else {
            actions = actions.child(
                Button::new(keys_btn_id)
                    .label("管理密钥")
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_provider_keys_sheet(
                            window,
                            cx,
                            tx_keys.clone(),
                            shell_for_keys.clone(),
                            cap_for_keys.clone(),
                        );
                    }),
            );
        }

        div()
            .px(px(18.))
            .py(px(14.))
            .when(row_idx > 0, |d| {
                d.border_t_1().border_color(c(p.outline_variant()))
            })
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                // Band 1: plan title + optional region badge + dead-right aligned status pill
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
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(dot(p, status))
                            .child(
                                text(type_scale::BODY, p.text_primary, variant.plan_title.clone())
                                    .font_weight(weight(600))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .when_some(variant.region_badge.as_ref(), |d, reg| {
                                d.child(subtle_pill(p, reg.clone()))
                            }),
                    )
                    .child(status_pill(p, status, status_label)),
            )
            .child(
                // Band 2: concise runtime metrics + unified action cluster
                div()
                    .pl(px(15.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                text(type_scale::SUB, p.text_secondary, meta_line)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .when_some(search_hit_line, |d, line| {
                                d.child(
                                    text(type_scale::SUB, p.accent_text(), line)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                )
                            }),
                    )
                    .child(actions),
            )
    }

    /// Dedicated brand-level section for optional quota/management/extra credential pools declared
    /// via `extra_pools`, `quota_pool`, or `ui-decl` `FieldKind::Secret { pool }`.
    fn provider_extra_pools_section(
        &self,
        live: &LiveMatrix,
        plugin_id: &str,
        anchor_cap: &ProviderCapabilityInfo,
        extra_pools: &[KeyPoolSpec],
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = self.hide_accounts();
        let mut box_div = tonal_section(p).overflow_hidden();

        for (idx, spec) in extra_pools.iter().enumerate() {
            let pool = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == plugin_id && kp.pool == spec.pool);
            let keys: &[PoolKeyStatus] = pool.map_or(&[], |kp| kp.keys.as_slice());
            let (st, healthy) = pool_health_status(keys);
            let configured = !keys.is_empty();
            let status_label = match st {
                Status::Ok => "已配置",
                Status::Warn => "冷却中",
                Status::Error => "密钥异常",
                Status::Idle => "未配置",
            };
            let sub_tag = format_extra_pool_subtitle(spec);

            let detail_line = if configured {
                let first_preview = keys
                    .first()
                    .map(|k| mask_account(&k.masked, hide_accounts))
                    .unwrap_or_default();
                if healthy == keys.len() {
                    if first_preview.is_empty() {
                        format!("已保存 {} 把密钥（正常）", keys.len())
                    } else {
                        format!("{} 把密钥 · {first_preview}（正常）", keys.len())
                    }
                } else {
                    format!("{} 把密钥（{healthy} 正常）", keys.len())
                }
            } else {
                spec.description.clone().unwrap_or_else(|| {
                    "可选凭据：添加后可在「用量与额度」查看剩余套餐与账户余额，不影响模型调用"
                        .to_string()
                })
            };

            let mut actions = div().flex_none().flex().items_center().gap(px(8.));
            if let Some(url) = spec.console_url.as_deref().filter(|s| !s.trim().is_empty()) {
                let target_url = url.to_string();
                actions = actions.child(
                    Button::new(SharedString::from(format!(
                        "prov-extra-url-{plugin_id}-{idx}"
                    )))
                    .label("获取密钥")
                    .ghost()
                    .compact()
                    .on_click(move |_, _, cx| {
                        cx.open_url(&target_url);
                    }),
                );
            }

            let tx_keys = live.tx.clone();
            let shell_entity = cx.entity().clone();
            let cap_for_sheet = anchor_cap.clone();
            let target_pool = spec.pool.clone();
            let btn_id = SharedString::from(format!("prov-extra-manage-{plugin_id}-{idx}"));
            if configured {
                actions = actions.child(
                    Button::new(btn_id)
                        .label("管理密钥")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_provider_keys_sheet_for_pool(
                                window,
                                cx,
                                tx_keys.clone(),
                                shell_entity.clone(),
                                cap_for_sheet.clone(),
                                Some(target_pool.clone()),
                            );
                        }),
                );
            } else {
                actions = actions.child(tonal_action_button(
                    btn_id,
                    p,
                    "添加密钥",
                    move |_, window, cx| {
                        open_provider_keys_sheet_for_pool(
                            window,
                            cx,
                            tx_keys.clone(),
                            shell_entity.clone(),
                            cap_for_sheet.clone(),
                            Some(target_pool.clone()),
                        );
                    },
                ));
            }

            box_div = box_div.child(
                div()
                    .px(px(18.))
                    .py(px(14.))
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(c(p.outline_variant()))
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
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
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(dot(p, st))
                                    .child(
                                        text(type_scale::BODY, p.text_primary, spec.label.clone())
                                            .font_weight(weight(600)),
                                    )
                                    .when_some(sub_tag, |d, tag| d.child(subtle_pill(p, tag))),
                            )
                            .child(status_pill(p, st, status_label)),
                    )
                    .child(
                        div()
                            .pl(px(15.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(text(type_scale::SUB, p.text_secondary, detail_line))
                                    .when(configured && spec.description.is_some(), |d| {
                                        d.child(text(
                                            type_scale::SUB,
                                            p.text_tertiary(),
                                            spec.description.clone().unwrap_or_default(),
                                        ))
                                    }),
                            )
                            .child(actions),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(2.))
            .child(
                div()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        text(type_scale::SUB, p.text_secondary, "附加密钥与额度查询")
                            .font_weight(weight(600)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_tertiary(),
                        "保存后自动同步至「用量与额度」页面",
                    )),
            )
            .child(box_div)
    }

    fn standalone_pool_row(
        &self,
        live: &LiveMatrix,
        pool: &PoolStatus,
        idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = self.hide_accounts();
        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        let tx_add = live.tx.clone();
        let pl_add = pool.plugin.clone();
        let po_add = pool.pool.clone();
        let add_title = format!("添加密钥 · {}", pool.pool);

        let mut row = div()
            .px(px(16.))
            .py(px(12.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.outline_variant()))
            })
            .flex()
            .flex_col()
            .gap(px(8.))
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
                            .items_center()
                            .gap(px(8.))
                            .child(dot(
                                p,
                                if healthy > 0 {
                                    Status::Ok
                                } else {
                                    Status::Idle
                                },
                            ))
                            .child(
                                text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("{} · {}", pool.plugin, pool.pool),
                                )
                                .font_weight(weight(500)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("{} 把密钥", pool.keys.len()),
                            )),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "sp-add-{}-{}-{idx}",
                            pool.plugin, pool.pool
                        )))
                        .label("添加密钥")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_add_key_sheet(
                                window,
                                cx,
                                tx_add.clone(),
                                pl_add.clone(),
                                po_add.clone(),
                                add_title.clone(),
                            );
                        }),
                    ),
            );

        for k in &pool.keys {
            let tx_edit = live.tx.clone();
            let pl_e = pool.plugin.clone();
            let po_e = pool.pool.clone();
            let key_clone = k.clone();
            let pl_r = pool.plugin.clone();
            let po_r = pool.pool.clone();
            let kid = k.id;
            row =
                row.child(
                    div()
                        .pl(px(16.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(text(
                                    type_scale::SUB,
                                    p.text_primary,
                                    mask_account(&k.label, hide_accounts),
                                ))
                                .child(mono(
                                    p.text_secondary,
                                    mask_account(&k.masked, hide_accounts),
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(4.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sp-edit-{}-{}-{kid}",
                                        pool.plugin, pool.pool
                                    )))
                                    .label("修改")
                                    .ghost()
                                    .compact()
                                    .on_click(
                                        move |_, window, cx| {
                                            open_edit_key_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                pl_e.clone(),
                                                po_e.clone(),
                                                key_clone.clone(),
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sp-del-{}-{}-{kid}",
                                        pool.plugin, pool.pool
                                    )))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RemovePoolKey {
                                                plugin: pl_r.clone(),
                                                pool: po_r.clone(),
                                                key_id: kid,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
        }
        row
    }

    // ------------------------------------------------------------------ Page 2: 路由与限制

    /// 2nd-level Material 3 left menu rail (`224px`) inside `PageId::Routing` matching
    /// `模型供应商`'s Master-Detail craft.
    fn routing_subnav_rail(
        &self,
        live: &LiveMatrix,
        router_cfg: &RouterConfigDto,
        active: RoutingSection,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let (custom_routes, auto_routes) = partition_router_routes(&router_cfg.routes);

        // Live summary subtitles for each 2nd-level routing category
        let policy_overrides = {
            let mut ids: BTreeSet<&str> = BTreeSet::new();
            for k in live.model_policy.per_agent_max_context_tokens.keys() {
                ids.insert(k.as_str());
            }
            for k in live.model_policy.per_agent_reasoning_effort.keys() {
                ids.insert(k.as_str());
            }
            ids.len()
        };
        let policy_cap_str = match live.model_policy.global_max_context_tokens {
            Some(v) if v > 0 => format!("全局 {}", format_context_tokens(v)),
            _ => "全局不限制".to_string(),
        };
        let policy_sub = if policy_overrides > 0 {
            format!("{policy_cap_str} · {policy_overrides} 项工具覆盖")
        } else {
            format!("{policy_cap_str} · 跟随默认")
        };

        let custom_count = custom_routes.len();
        let auto_count = auto_routes.len();
        let alias_count = router_cfg.aliases.len();
        let routes_sub = match (custom_count > 0, auto_count > 0) {
            (true, true) => format!("{custom_count} 自定义 · {auto_count} 自动"),
            (true, false) => format!("{custom_count} 自定义 · {alias_count} 别名"),
            (false, true) => format!("{auto_count} 自动同步 · {alias_count} 别名"),
            (false, false) => format!("{alias_count} 别名 · 按模型直连"),
        };

        let lossy_label = if live.protocol.config.lossy_mode == ProtocolLossyMode::Strict {
            "严格模式"
        } else {
            "兼容模式"
        };
        let protocol_sub = match live.protocol.active_plugin.as_deref() {
            Some(pid) if !pid.trim().is_empty() => format!("{pid} · {lossy_label}"),
            _ => format!("内置 4 协议 · {lossy_label}"),
        };

        let mut items: Vec<(RoutingSection, IconName, &'static str, String)> = vec![
            (
                RoutingSection::ModelPolicy,
                IconName::Settings2,
                "上下文与思考强度",
                policy_sub,
            ),
            (
                RoutingSection::Routes,
                IconName::Replace,
                "路线与别名",
                routes_sub,
            ),
            (
                RoutingSection::Protocol,
                IconName::Network,
                "协议转换",
                protocol_sub,
            ),
        ];

        if !live.pipeline.middlewares.is_empty() {
            let total_mw = live.pipeline.middlewares.len();
            let enabled_mw = live
                .pipeline
                .middlewares
                .iter()
                .filter(|m| m.enabled)
                .count();
            items.push((
                RoutingSection::Pipeline,
                IconName::GalleryVerticalEnd,
                "请求处理",
                format!("已启用 {enabled_mw} / {total_mw} 个插件"),
            ));
        }

        let mut rail_box = tonal_section(p).p(px(6.)).gap(px(4.));
        for (section, icon, title, subtitle) in items {
            let selected = section == active;
            let title_fg = if selected {
                p.on_primary_container()
            } else {
                p.text_primary
            };
            let sub_fg = if selected {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            let icon_fg = if selected {
                p.on_primary_container()
            } else {
                p.text_secondary
            };

            rail_box = rail_box.child(
                div()
                    .id(SharedString::from(format!(
                        "routing-subnav-{}",
                        section.as_key()
                    )))
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c(p.primary_container())))
                    .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(Icon::new(icon).size(px(15.)).text_color(c(icon_fg)))
                                    .child(
                                        text(type_scale::BODY, title_fg, title)
                                            .font_weight(weight(if selected { 600 } else { 500 }))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px(13.))
                                    .text_color(c(if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_tertiary()
                                    })),
                            ),
                    )
                    .child(
                        div().pl(px(23.)).child(
                            text(type_scale::SUB, sub_fg, subtitle)
                                .when(selected, |d| d.opacity(0.86))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        select_routing_section(section, cx);
                        cx.notify();
                    })),
            );
        }

        div()
            .w(px(224.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().px(px(4.)).child(
                text(type_scale::SUB, p.text_secondary, "路由与策略分组").font_weight(weight(500)),
            ))
            .child(rail_box)
    }

    fn live_routing_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let caps = effective_provider_capabilities(live);
        let router_cfg = effective_router_config(&live.router_config, &live.router_settings);
        let has_middlewares = !live.pipeline.middlewares.is_empty();
        let saved_section = cx
            .try_global::<ModelsUiGlobal>()
            .map(|g| g.selected_routing_section)
            .unwrap_or_default();
        let active_section = resolve_routing_section(saved_section, has_middlewares);

        let header = page_header_bar(
            p,
            "路由与限制",
            Some(
                "设置上下文长度上限、AI 工具默认思考强度、自定义路线与别名、跨协议转换与请求处理"
                    .into(),
            ),
            None,
        );

        let left_rail = self.routing_subnav_rail(live, &router_cfg, active_section, cx);
        let detail_inner = match active_section {
            RoutingSection::ModelPolicy => self.model_policy_panel(live, cx).into_any_element(),
            RoutingSection::Routes => self
                .routing_routes_section(live, &caps, &router_cfg, cx)
                .into_any_element(),
            RoutingSection::Protocol => self
                .protocol_translation_section(live, cx)
                .into_any_element(),
            RoutingSection::Pipeline => self.middleware_order_section(live, cx).into_any_element(),
        };
        let detail_wrap = div()
            .w_full()
            .max_w(px(860.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(detail_inner);

        let split_body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .flex()
            .items_stretch()
            .gap(px(20.))
            .child(left_rail)
            .child(
                scroll_column(SharedString::from(format!(
                    "live-router-scroll-{}",
                    active_section.as_key()
                )))
                .flex_1()
                .min_w_0()
                .child(detail_wrap),
            );

        self.padded()
            .gap(px(14.))
            .child(header)
            .child(split_body)
            .into_any_element()
    }

    #[inline(never)]
    fn routing_pager_bar(
        &self,
        id_prefix: &'static str,
        summary: String,
        cur_page: usize,
        total_pages: usize,
        is_auto_routes: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let prev_page = cur_page.saturating_sub(1);
        let next_page = (cur_page + 1).min(total_pages - 1);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(text(type_scale::SUB, p.text_tertiary(), summary))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-prev")))
                            .label("上一页")
                            .ghost()
                            .compact()
                            .disabled(cur_page == 0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut m = this.models_ui.borrow_mut();
                                if is_auto_routes {
                                    m.auto_routes_page = prev_page;
                                } else {
                                    m.default_route_page = prev_page;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-next")))
                            .label("下一页")
                            .ghost()
                            .compact()
                            .disabled(cur_page + 1 >= total_pages)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut m = this.models_ui.borrow_mut();
                                if is_auto_routes {
                                    m.auto_routes_page = next_page;
                                } else {
                                    m.default_route_page = next_page;
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    #[inline(never)]
    fn routing_default_picker_list(
        &self,
        router_cfg: &RouterConfigDto,
        candidates: &[(&RouterRouteDto, bool)],
        cx: &mut Context<Self>,
    ) -> Div {
        const DEFAULT_PICKER_PAGE_SIZE: usize = 8;
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let total_cands = candidates.len();
        let total_pages = total_cands.div_ceil(DEFAULT_PICKER_PAGE_SIZE).max(1);
        let cur_page = self
            .models_ui
            .borrow()
            .default_route_page
            .min(total_pages - 1);
        let page_slice = &candidates[cur_page * DEFAULT_PICKER_PAGE_SIZE
            ..((cur_page + 1) * DEFAULT_PICKER_PAGE_SIZE).min(total_cands)];
        let mut rows = div()
            .flex_shrink_0()
            .w_full()
            .rounded(px(8.))
            .bg(c(p.surface_container_high()))
            .p(px(4.))
            .flex()
            .flex_col()
            .gap(px(2.));
        for (idx, (r, is_auto)) in page_slice.iter().copied().enumerate() {
            let is_def = router_cfg.default_route.as_deref() == Some(r.name.as_str());
            let mut next_cfg = router_cfg.clone();
            next_cfg.default_route = Some(r.name.clone());
            rows = rows.child(
                div()
                    .id(SharedString::from(format!(
                        "rt-def-pick-row-{cur_page}-{idx}"
                    )))
                    .flex_shrink_0()
                    .min_h(px(32.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(is_def, |d| d.bg(c(p.primary_container())))
                    .when(!is_def, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                mono(
                                    if is_def {
                                        p.on_primary_container()
                                    } else {
                                        p.text_primary
                                    },
                                    r.name.clone(),
                                    cx,
                                )
                                .font_weight(weight(if is_def { 600 } else { 400 }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                            )
                            .child(subtle_pill(p, if is_auto { "自动同步" } else { "自定义" })),
                    )
                    .when(is_def, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(13.))
                                .text_color(c(p.on_primary_container())),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(live) = &this.live {
                            dispatch_router_save(live, next_cfg.clone());
                        }
                        if cx.has_global::<ModelsUiGlobal>() {
                            cx.global_mut::<ModelsUiGlobal>().default_route_picker_open = false;
                        }
                        cx.notify();
                    })),
            );
        }
        let mut wrap = div().flex().flex_col().gap(px(8.)).child(rows);
        if total_pages > 1 {
            wrap = wrap.child(self.routing_pager_bar(
                "rt-def-pick",
                format!(
                    "共 {total_cands} 项 · 第 {} / {total_pages} 页",
                    cur_page + 1
                ),
                cur_page,
                total_pages,
                false,
                cx,
            ));
        }
        wrap
    }

    fn routing_routes_section(
        &self,
        live: &LiveMatrix,
        caps: &[ProviderCapabilityInfo],
        router_cfg: &RouterConfigDto,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let palette_copy = *p;
        let reduce_motion = self.reduce_motion();
        let catalog = build_route_catalog(
            caps,
            &live.keypools,
            &live.provider_models.providers,
            &live.peers,
        );
        let (custom_routes, auto_routes) = partition_router_routes(&router_cfg.routes);
        let route_names: Vec<String> = custom_routes
            .iter()
            .chain(auto_routes.iter())
            .map(|r| r.name.clone())
            .collect();

        let (show_auto_routes, default_picker_open) = cx
            .try_global::<ModelsUiGlobal>()
            .map(|g| (g.show_auto_routes, g.default_route_picker_open))
            .unwrap_or_default();
        let (auto_query, default_query) = {
            let m = self.models_ui.borrow();
            (
                m.auto_routes_search_query.clone(),
                m.default_route_search_query.clone(),
            )
        };

        let tx_alias = live.tx.clone();
        let cfg_alias = router_cfg.clone();
        let rnames_alias = route_names.clone();
        let tx_route = live.tx.clone();
        let cfg_route = router_cfg.clone();
        let catalog_add = catalog.clone();
        let legacy_opt = is_legacy_router_only(&live.router_config, &live.router_settings)
            .then(|| live.router_settings.clone());
        let legacy_alias = legacy_opt.clone();
        let legacy_add_route = legacy_opt.clone();

        let header = section_heading(
            p,
            IconName::Replace,
            "默认模型、自定义路线与别名",
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("rt-add-alias-btn")
                            .label("添加别名")
                            .icon(IconName::Plus)
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_router_alias_sheet(
                                    window,
                                    cx,
                                    tx_alias.clone(),
                                    reduce_motion,
                                    cfg_alias.clone(),
                                    legacy_alias.clone(),
                                    None,
                                    rnames_alias.clone(),
                                );
                            }),
                    )
                    .child(
                        Button::new("rt-add-route-btn")
                            .label("添加路线")
                            .icon(IconName::Plus)
                            .primary()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_router_route_sheet(
                                    window,
                                    cx,
                                    tx_route.clone(),
                                    palette_copy,
                                    reduce_motion,
                                    cfg_route.clone(),
                                    legacy_add_route.clone(),
                                    None,
                                    None,
                                    catalog_add.clone(),
                                );
                            }),
                    )
                    .into_any_element(),
            ),
        );

        // 1. Default model selector card (custom routes first + searchable bounded scroll picker, NO `.take(12)` cap)
        let total_routes = router_cfg.routes.len();
        let mut default_bar = tonal_section(p).px(px(16.)).py(px(12.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            text(type_scale::BODY, p.text_primary, "默认模型")
                                .font_weight(weight(600)),
                        )
                        .child(match &router_cfg.default_route {
                            Some(name) => {
                                mono(p.accent_text(), name.clone(), cx).font_weight(weight(600))
                            }
                            None => text(
                                type_scale::SUB,
                                p.text_tertiary(),
                                "未指定（按请求模型直连）",
                            ),
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(total_routes > 0, |d| {
                            d.child(
                                Button::new("rt-toggle-default-picker")
                                    .label(if default_picker_open {
                                        "收起选择器".to_string()
                                    } else {
                                        format!("选择默认模型（{total_routes}）")
                                    })
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        if !cx.has_global::<ModelsUiGlobal>() {
                                            cx.set_global(ModelsUiGlobal::default());
                                        }
                                        let g = cx.global_mut::<ModelsUiGlobal>();
                                        g.default_route_picker_open = !g.default_route_picker_open;
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(router_cfg.default_route.is_some(), |d| {
                            let mut cleared = router_cfg.clone();
                            cleared.default_route = None;
                            d.child(
                                Button::new("rt-clear-default")
                                    .label("清除默认")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &this.live {
                                            dispatch_router_save(live, cleared.clone());
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        );

        // Quick 1-click pills: custom routes first (and all routes directly when total <= 8)
        if !default_picker_open && total_routes > 0 {
            let quick_list: Vec<&RouterRouteDto> = if total_routes <= 8 {
                custom_routes
                    .iter()
                    .chain(auto_routes.iter())
                    .copied()
                    .collect()
            } else {
                custom_routes.clone()
            };
            if !quick_list.is_empty() {
                let mut quick_picks = div().flex_shrink_0().flex().flex_wrap().gap(px(6.));
                for (idx, r) in quick_list.iter().take(12).enumerate() {
                    let is_def = router_cfg.default_route.as_deref() == Some(r.name.as_str());
                    let mut next_cfg = router_cfg.clone();
                    next_cfg.default_route = Some(r.name.clone());
                    quick_picks =
                        quick_picks.child(
                            div()
                                .id(SharedString::from(format!("rt-quick-def-{idx}")))
                                .h(px(28.))
                                .px(px(10.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if is_def {
                                    c(p.primary_container())
                                } else {
                                    c(p.surface_container_high())
                                })
                                .hover(move |d| d.bg(hover_bg))
                                .flex()
                                .items_center()
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if is_def {
                                            p.on_primary_container()
                                        } else {
                                            p.text_secondary
                                        },
                                        r.name.clone(),
                                    )
                                    .font_weight(weight(if is_def { 600 } else { 400 })),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(live) = &this.live {
                                        dispatch_router_save(live, next_cfg.clone());
                                    }
                                    cx.notify();
                                })),
                        );
                }
                default_bar = default_bar.child(quick_picks);
                if quick_list.len() > 12 {
                    default_bar = default_bar.child(text(
                        type_scale::SUB,
                        p.text_tertiary(),
                        format!(
                            "已展示前 12 条常用路线，点击「选择默认模型（{total_routes}）」可搜索并翻页查看全部。"
                        ),
                    ));
                }
            }
            if total_routes > 8 && !auto_routes.is_empty() {
                default_bar = default_bar.child(text(
                    type_scale::SUB,
                    p.text_tertiary(),
                    format!(
                        "点击「选择默认模型（{total_routes}）」可搜索并翻页选择任意自定义或已自动同步的模型。"
                    ),
                ));
            }
        }

        if default_picker_open && total_routes > 0 {
            let search_view = self.routing_search_bar(
                RoutingSearchTarget::DefaultModel,
                "搜索模型或路线名称…",
                "rt-clear-default-search",
                cx,
            );
            let candidates =
                ordered_default_route_candidates(&custom_routes, &auto_routes, &default_query);
            default_bar = default_bar.child(search_view);
            if candidates.is_empty() {
                default_bar = default_bar.child(text(
                    type_scale::SUB,
                    p.text_tertiary(),
                    "没有符合当前搜索条件的路线或模型。",
                ));
            } else {
                default_bar = default_bar.child(self.routing_default_picker_list(
                    router_cfg,
                    &candidates,
                    cx,
                ));
            }
        }

        // 2. Custom routes front and center (`!route.auto_discovered`)
        let render_candidates_row = |route: &RouterRouteDto, cx: &App| {
            let mut cand_row = div().flex().items_center().flex_wrap().gap(px(6.));
            for (ci, cand) in route.candidates.iter().enumerate() {
                if ci > 0 {
                    cand_row = cand_row.child(text(type_scale::SUB, p.text_tertiary(), "→"));
                }
                let is_peer = cand.target.as_deref() == Some("peer")
                    || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                let prov_badge = if is_peer {
                    format!(
                        "共享节点 {}",
                        cand.peer_id
                            .as_deref()
                            .or(cand.provider.as_deref())
                            .unwrap_or("remote")
                    )
                } else {
                    resolve_provider_display_name(
                        caps,
                        cand.plugin.as_deref(),
                        cand.provider.as_deref(),
                    )
                };
                let model_part = if cand.model.trim().is_empty() {
                    route.name.clone()
                } else {
                    cand.model.clone()
                };
                cand_row = cand_row.child(
                    div()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .bg(c(p.surface_container_high()))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            text(type_scale::SUB, p.text_primary, prov_badge)
                                .font_weight(weight(500)),
                        )
                        .child(mono(p.text_secondary, model_part, cx)),
                );
            }
            cand_row
        };

        let custom_routes_list = if custom_routes.is_empty() {
            let tx_empty_add = live.tx.clone();
            let cfg_empty_add = router_cfg.clone();
            let legacy_empty_add = legacy_opt.clone();
            let catalog_empty_add = catalog.clone();
            tonal_section(p)
                .p(px(16.))
                .gap(px(10.))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "尚未添加自定义路线。你已启用的供应商模型会自动可用；仅在需要多供应商顺次备用、轮询或自定义对外模型名时，才需要手动创建路线。",
                ))
                .child(
                    div().flex().child(
                        Button::new("rt-empty-add-custom")
                            .label("添加自定义路线")
                            .icon(IconName::Plus)
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_router_route_sheet(
                                    window,
                                    cx,
                                    tx_empty_add.clone(),
                                    palette_copy,
                                    reduce_motion,
                                    cfg_empty_add.clone(),
                                    legacy_empty_add.clone(),
                                    None,
                                    None,
                                    catalog_empty_add.clone(),
                                );
                            }),
                    ),
                )
        } else {
            let mut box_div = tonal_section(p).overflow_hidden();
            for (idx, route) in custom_routes.iter().enumerate() {
                let is_def = router_cfg.default_route.as_deref() == Some(route.name.as_str());
                let strat = route_strategy_label(&route.strategy);
                let cand_row = render_candidates_row(route, cx);

                let tx_edit = live.tx.clone();
                let cfg_edit = router_cfg.clone();
                let legacy_edit_route = legacy_opt.clone();
                let rname = route.name.clone();
                let catalog_edit = catalog.clone();

                let mut after_del = router_cfg.clone();
                after_del.routes.retain(|r| r.name != route.name);
                if after_del.default_route.as_deref() == Some(route.name.as_str()) {
                    after_del.default_route = None;
                }

                let mut as_default = router_cfg.clone();
                as_default.default_route = Some(route.name.clone());

                let mut meta_note = strat.to_string();
                if route.allow_cross_zone_fallback {
                    meta_note.push_str(" · 允许跨区备用");
                }

                box_div = box_div.child(
                    div()
                        .flex_shrink_0()
                        .min_h(px(60.))
                        .px(px(16.))
                        .py(px(12.))
                        .when(idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .hover(move |d| d.bg(hover_bg))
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
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(8.))
                                        .child(
                                            text(
                                                type_scale::BODY,
                                                p.text_primary,
                                                route.name.clone(),
                                            )
                                            .font_weight(weight(600)),
                                        )
                                        .when(is_def, |d| {
                                            d.child(
                                                div()
                                                    .px(px(8.))
                                                    .py(px(1.))
                                                    .rounded_full()
                                                    .bg(c(p.primary_container()))
                                                    .child(
                                                        text(
                                                            type_scale::SUB,
                                                            p.on_primary_container(),
                                                            "默认",
                                                        )
                                                        .font_weight(weight(600)),
                                                    ),
                                            )
                                        })
                                        .child(text(type_scale::SUB, p.text_secondary, meta_note)),
                                )
                                .child(cand_row),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .when(!is_def, |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!("rt-def-{idx}")))
                                            .label("设为默认")
                                            .ghost()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &this.live {
                                                    dispatch_router_save(live, as_default.clone());
                                                }
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!("rt-edit-{idx}")))
                                        .label("编辑")
                                        .outline()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_router_route_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                palette_copy,
                                                reduce_motion,
                                                cfg_edit.clone(),
                                                legacy_edit_route.clone(),
                                                Some(rname.clone()),
                                                None,
                                                catalog_edit.clone(),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rt-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &this.live {
                                                dispatch_router_save(live, after_del.clone());
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            box_div
        };

        let custom_section = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("自定义路线（{}）", custom_routes.len()),
                        )
                        .font_weight(weight(600)),
                    ),
            )
            .child(custom_routes_list);

        // 3. Aliases sub-list
        let aliases_content = if router_cfg.aliases.is_empty() {
            tonal_section(p).p(px(14.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未设置模型别名。可为常用模型设置简短名称（如 smart、fast），便于在 AI 工具中快速切换。",
            ))
        } else {
            let mut alias_box = tonal_section(p).overflow_hidden();
            for (idx, (alias, target)) in router_cfg.aliases.iter().enumerate() {
                let tx_e = live.tx.clone();
                let cfg_e = router_cfg.clone();
                let legacy_e = legacy_opt.clone();
                let init_pair = (alias.clone(), target.clone());
                let rnames_e = route_names.clone();
                let mut after_del = router_cfg.clone();
                after_del.aliases.remove(alias);
                alias_box = alias_box.child(
                    div()
                        .flex_shrink_0()
                        .min_h(px(48.))
                        .px(px(16.))
                        .py(px(8.))
                        .when(idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    mono(p.text_primary, alias.clone(), cx)
                                        .font_weight(weight(600)),
                                )
                                .child(text(type_scale::SUB, p.text_tertiary(), "→"))
                                .child(mono(p.text_secondary, target.clone(), cx)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(4.))
                                .child(
                                    Button::new(SharedString::from(format!("alias-edit-{idx}")))
                                        .label("编辑")
                                        .ghost()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_router_alias_sheet(
                                                window,
                                                cx,
                                                tx_e.clone(),
                                                reduce_motion,
                                                cfg_e.clone(),
                                                legacy_e.clone(),
                                                Some(init_pair.clone()),
                                                rnames_e.clone(),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("alias-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &this.live {
                                                dispatch_router_save(live, after_del.clone());
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            alias_box
        };

        let aliases_section = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("模型别名（{}）", router_cfg.aliases.len()),
                )
                .font_weight(weight(600)),
            )
            .child(aliases_content);

        // 4. Collapsed-by-default tonal disclosure section for auto-discovered routes
        let auto_section = if auto_routes.is_empty() {
            None
        } else {
            let mut disclosure = tonal_section(p).overflow_hidden().child(
                div()
                    .id("rt-auto-routes-toggle")
                    .flex_shrink_0()
                    .px(px(16.))
                    .py(px(12.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(if show_auto_routes {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(15.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            format!(
                                                "已自动同步的模型路线（{}）",
                                                auto_routes.len()
                                            ),
                                        )
                                        .font_weight(weight(600)),
                                    )
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "由已启用的供应商模型自动生成，可直接调用；仅需多供应商备用或自定义规则时才需转为自定义路线。",
                                    )),
                            ),
                    )
                    .child(
                        text(
                            type_scale::SUB,
                            p.accent_text(),
                            if show_auto_routes {
                                "收起"
                            } else {
                                "展开查看"
                            },
                        )
                        .font_weight(weight(500))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        if !cx.has_global::<ModelsUiGlobal>() {
                            cx.set_global(ModelsUiGlobal::default());
                        }
                        let g = cx.global_mut::<ModelsUiGlobal>();
                        g.show_auto_routes = !g.show_auto_routes;
                        cx.notify();
                    })),
            );

            if show_auto_routes {
                let search_view = self.routing_search_bar(
                    RoutingSearchTarget::AutoRoutes,
                    "搜索已自动同步的模型或供应商…",
                    "rt-clear-auto-search",
                    cx,
                );
                let filtered_auto = filter_auto_routes(&auto_routes, caps, &auto_query);
                let mut expanded_body = div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .px(px(16.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(div().flex_1().min_w_0().child(search_view))
                            .child(
                                text(
                                    type_scale::SUB,
                                    p.text_tertiary(),
                                    format!(
                                        "显示 {} / {} 条",
                                        filtered_auto.len(),
                                        auto_routes.len()
                                    ),
                                )
                                .whitespace_nowrap(),
                            ),
                    );

                if filtered_auto.is_empty() {
                    expanded_body = expanded_body.child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "没有符合当前搜索条件的自动同步路线。",
                    ));
                } else {
                    const AUTO_ROUTES_PAGE_SIZE: usize = 8;
                    let total_auto = filtered_auto.len();
                    let total_pages = total_auto.div_ceil(AUTO_ROUTES_PAGE_SIZE).max(1);
                    let cur_page = self
                        .models_ui
                        .borrow()
                        .auto_routes_page
                        .min(total_pages - 1);
                    let page_slice = &filtered_auto[cur_page * AUTO_ROUTES_PAGE_SIZE
                        ..((cur_page + 1) * AUTO_ROUTES_PAGE_SIZE).min(total_auto)];
                    let mut rows_wrap = div()
                        .flex_shrink_0()
                        .w_full()
                        .rounded(px(8.))
                        .bg(c(p.surface_container_high()))
                        .overflow_hidden()
                        .flex()
                        .flex_col();
                    for (idx, route) in page_slice.iter().copied().enumerate() {
                        let is_def =
                            router_cfg.default_route.as_deref() == Some(route.name.as_str());
                        let cand_row = render_candidates_row(route, cx);
                        let mut as_default = router_cfg.clone();
                        as_default.default_route = Some(route.name.clone());

                        let tx_edit = live.tx.clone();
                        let cfg_edit = router_cfg.clone();
                        let legacy_edit_route = legacy_opt.clone();
                        let rname = route.name.clone();
                        let catalog_edit = catalog.clone();

                        rows_wrap = rows_wrap.child(
                            div()
                                .flex_shrink_0()
                                .min_h(px(54.))
                                .px(px(12.))
                                .py(px(8.))
                                .when(idx > 0, |d| {
                                    d.border_t_1().border_color(c(p.outline_variant()))
                                })
                                .hover(move |d| d.bg(hover_bg))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .flex_wrap()
                                                .gap(px(6.))
                                                .child(
                                                    mono(p.text_primary, route.name.clone(), cx)
                                                        .font_weight(weight(500)),
                                                )
                                                .when(is_def, |d| {
                                                    d.child(
                                                        div()
                                                            .px(px(7.))
                                                            .py(px(1.))
                                                            .rounded_full()
                                                            .bg(c(p.primary_container()))
                                                            .child(
                                                                text(
                                                                    type_scale::SUB,
                                                                    p.on_primary_container(),
                                                                    "默认",
                                                                )
                                                                .font_weight(weight(600)),
                                                            ),
                                                    )
                                                }),
                                        )
                                        .child(cand_row),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .when(!is_def, |d| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "rt-auto-def-{cur_page}-{idx}"
                                                )))
                                                .label("设为默认")
                                                .ghost()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &this.live {
                                                        dispatch_router_save(
                                                            live,
                                                            as_default.clone(),
                                                        );
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "rt-auto-custom-{cur_page}-{idx}"
                                            )))
                                            .label("自定义")
                                            .outline()
                                            .compact()
                                            .on_click(move |_, window, cx| {
                                                open_router_route_sheet(
                                                    window,
                                                    cx,
                                                    tx_edit.clone(),
                                                    palette_copy,
                                                    reduce_motion,
                                                    cfg_edit.clone(),
                                                    legacy_edit_route.clone(),
                                                    Some(rname.clone()),
                                                    None,
                                                    catalog_edit.clone(),
                                                );
                                            }),
                                        ),
                                ),
                        );
                    }
                    expanded_body = expanded_body.child(rows_wrap);
                    if total_pages > 1 {
                        expanded_body = expanded_body.child(self.routing_pager_bar(
                            "rt-auto",
                            format!(
                                "共 {total_auto} 条自动路线 · 第 {} / {total_pages} 页",
                                cur_page + 1
                            ),
                            cur_page,
                            total_pages,
                            true,
                            cx,
                        ));
                    }
                }
                disclosure = disclosure.child(expanded_body);
            }
            Some(disclosure)
        };

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(header)
            .child(default_bar)
            .child(custom_section)
            .child(aliases_section)
            .when_some(auto_section, |d, section| d.child(section))
    }

    fn middleware_order_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let total = live.pipeline.middlewares.len();
        let mut rows_box = tonal_section(p).overflow_hidden();

        for (idx, mw) in live.pipeline.middlewares.iter().enumerate() {
            let st = if !mw.active || !mw.enabled {
                Status::Idle
            } else if mw.error_count > 0 {
                Status::Warn
            } else {
                Status::Ok
            };
            let policy_label = match mw.on_error {
                MiddlewareErrorPolicy::FailClosed => "出错时拦截",
                MiddlewareErrorPolicy::FailOpen | _ => "出错时继续",
            };
            let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
            let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
            let surface_label = match (has_inf, has_mcp) {
                (true, true) => "全部请求",
                (true, false) => "仅模型请求",
                (false, true) => "仅工具请求",
                (false, false) => "未选择范围",
            };

            let mut controls = div().flex_none().flex().items_center().gap(px(6.));
            if idx > 0 {
                controls = controls.child(
                    Button::new(SharedString::from(format!("mw-up-{}", mw.plugin_id)))
                        .label("上移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx < cfg.middlewares.len() && idx > 0 {
                                    cfg.middlewares.swap(idx - 1, idx);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            if idx + 1 < total {
                controls = controls.child(
                    Button::new(SharedString::from(format!("mw-down-{}", mw.plugin_id)))
                        .label("下移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx + 1 < cfg.middlewares.len() {
                                    cfg.middlewares.swap(idx, idx + 1);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            controls = controls
                .child(
                    Button::new(SharedString::from(format!("mw-surface-{}", mw.plugin_id)))
                        .label(surface_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    let inf = item.surfaces.contains(&PipelineSurface::Inference);
                                    let mcp = item.surfaces.contains(&PipelineSurface::Mcp);
                                    item.surfaces = match (inf, mcp) {
                                        (true, true) => vec![PipelineSurface::Inference],
                                        (true, false) => vec![PipelineSurface::Mcp],
                                        _ => vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("mw-policy-{}", mw.plugin_id)))
                        .label(policy_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.on_error = match item.on_error {
                                        MiddlewareErrorPolicy::FailClosed => {
                                            MiddlewareErrorPolicy::FailOpen
                                        }
                                        MiddlewareErrorPolicy::FailOpen | _ => {
                                            MiddlewareErrorPolicy::FailClosed
                                        }
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Switch::new(SharedString::from(format!("mw-switch-{}", mw.plugin_id)))
                        .checked(mw.enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.enabled = *checked;
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );

            let stats_line = if mw.error_count > 0 {
                format!(
                    "已处理 {} 次 · 出错 {} 次",
                    mw.requests_processed, mw.error_count
                )
            } else {
                format!("已处理 {} 次", mw.requests_processed)
            };

            rows_box = rows_box.child(
                div()
                    .min_h(px(56.))
                    .px(px(16.))
                    .py(px(10.))
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(c(p.outline_variant()))
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                text(type_scale::SUB, p.text_tertiary(), format!("{}", idx + 1))
                                    .font_weight(weight(600)),
                            )
                            .child(dot(p, st))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            mw.plugin_id.clone(),
                                        )
                                        .font_weight(weight(500)),
                                    )
                                    .child(text(
                                        type_scale::SUB,
                                        if mw.error_count > 0 {
                                            status_color(p, Status::Warn)
                                        } else {
                                            p.text_secondary
                                        },
                                        stats_line,
                                    )),
                            ),
                    )
                    .child(controls),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Settings2,
                format!("请求拦截顺序（{total}）"),
                None,
            ))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "请求会按从上到下的顺序依次经过已启用的处理插件。",
            ))
            .child(rows_box)
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::{KeyPoolSpec, ProviderModelItem};

    use super::*;
    use crate::plugins::PluginHost;

    fn sample_installed(id: &str, slots: &[&str]) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: slots.iter().map(|s| (*s).to_string()).collect(),
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: vec![],
            capabilities: Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn keypool_options_use_generic_extra_pools_and_exclude_mcp_pools() {
        let caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "GLM".into(),
                provider_id: "glm".into(),
                name: "GLM (BigModel)".into(),
                auth: vec!["api_key".into(), "bigmodel".into()],
                quota_supported: Some(true),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-multi".into(),
                plugin_name: "MultiKey".into(),
                provider_id: "multi".into(),
                name: "MultiKey AI".into(),
                auth: vec!["api_key".into()],
                extra_pools: vec![KeyPoolSpec {
                    pool: "multi-mgmt".into(),
                    label: "Management Key".into(),
                    purpose: Some("quota".into()),
                    optional: true,
                    ..KeyPoolSpec::default()
                }],
                ..ProviderCapabilityInfo::default()
            },
        ];
        let providers: Vec<ProviderDescriptorInfo> = caps.iter().cloned().map(Into::into).collect();
        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "main".into(),
                    masked: "glm-••••1234".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
            PoolStatus {
                plugin: "mcp-hub".into(),
                pool: "context7".into(),
                strategy: "round_robin".into(),
                keys: vec![],
            },
        ];
        let installed = vec![
            sample_installed("provider-glm", &["provider"]),
            sample_installed("provider-multi", &["provider"]),
            sample_installed("mcp-hub", &["mcp"]),
        ];

        assert!(!is_model_provider_plugin(&providers, &installed, "mcp-hub"));
        assert!(is_model_provider_plugin(
            &providers,
            &installed,
            "provider-glm"
        ));

        let opts = build_keypool_options(&caps, &providers, &keypools, &installed, &Value::Null);
        assert_eq!(opts.len(), 3);
        assert_eq!(opts[0].plugin_id, "provider-glm");
        assert_eq!(opts[0].key_count, 1);
        assert_eq!(opts[1].plugin_id, "provider-multi");
        assert_eq!(opts[1].pool, "multi");
        assert!(!opts[1].is_quota_pool);
        assert_eq!(opts[2].pool, "multi-mgmt");
        assert!(opts[2].is_quota_pool);
        assert!(opts.iter().all(|o| !o.plugin_id.starts_with("mcp")));
    }

    #[core::prelude::v1::test]
    fn route_catalog_prioritizes_configured_providers_and_excludes_extra_pools() {
        let caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-multi".into(),
                plugin_name: "Multi".into(),
                provider_id: "multi".into(),
                name: "Multi".into(),
                auth: vec!["api_key".into()],
                extra_pools: vec![KeyPoolSpec {
                    pool: "multi-mgmt".into(),
                    label: "Management".into(),
                    optional: true,
                    ..KeyPoolSpec::default()
                }],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "GLM".into(),
                provider_id: "glm".into(),
                name: "GLM (BigModel)".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
        ];
        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "main".into(),
                    masked: "glm-••••1234".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
            PoolStatus {
                plugin: "provider-multi".into(),
                pool: "multi-mgmt".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 2,
                    label: "mgmt".into(),
                    masked: "mg-••••9999".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
        ];
        let models = vec![ProviderModelsEntry {
            plugin_id: "provider-glm".into(),
            provider_id: "glm".into(),
            label: "GLM".into(),
            pool: "glm".into(),
            protocols: vec!["openai".into(), "anthropic".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![
                ProviderModelItem {
                    id: "glm-4.7".into(),
                    name: "GLM-4.7".into(),
                    protocols: vec!["openai".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "glm-disabled".into(),
                    name: "GLM-Disabled".into(),
                    enabled: false,
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }];

        let catalog = build_route_catalog(&caps, &keypools, &models, &[]);
        assert_eq!(catalog.providers.len(), 2);
        assert_eq!(catalog.providers[0].provider_id, "glm");
        assert!(catalog.providers[0].has_keys);
        assert_eq!(catalog.providers[0].models.len(), 1);
        assert_eq!(catalog.providers[0].models[0].id, "glm-4.7");
        assert_eq!(catalog.providers[1].provider_id, "multi");
        assert!(!catalog.providers[1].has_keys);
        assert_eq!(catalog.providers[1].pools, vec!["multi".to_string()]);
    }

    #[core::prelude::v1::test]
    fn custom_instances_plugin_prefers_capability_flag_over_legacy_id() {
        let caps = vec![ProviderCapabilityInfo {
            plugin_id: "provider-custom-gw".into(),
            provider_id: "custom".into(),
            supports_custom_instances: true,
            ..ProviderCapabilityInfo::default()
        }];
        assert_eq!(
            custom_instances_plugin_id(&caps, &[], &[]).as_deref(),
            Some("provider-custom-gw")
        );
        // Capabilities loaded with no custom-instance support -> None (does not assume provider-std)
        let caps_none = vec![ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            supports_custom_instances: false,
            ..ProviderCapabilityInfo::default()
        }];
        assert_eq!(custom_instances_plugin_id(&caps_none, &[], &[]), None);
        // Fallback only when capabilities haven't loaded yet
        let installed = vec![sample_installed("provider-std", &["provider"])];
        assert_eq!(
            custom_instances_plugin_id(&[], &[], &installed).as_deref(),
            Some("provider-std")
        );
    }

    #[core::prelude::v1::test]
    fn parse_context_tokens_supports_empty_numeric_and_suffixes() {
        assert_eq!(parse_context_tokens_input(""), Ok(None));
        assert_eq!(parse_context_tokens_input("0"), Ok(None));
        assert_eq!(parse_context_tokens_input("不限制"), Ok(None));
        assert_eq!(parse_context_tokens_input("200K"), Ok(Some(200_000)));
        assert_eq!(parse_context_tokens_input("1m"), Ok(Some(1_000_000)));
        assert_eq!(parse_context_tokens_input("524,288"), Ok(Some(524_288)));
        assert!(parse_context_tokens_input("512").is_err());
        assert!(parse_context_tokens_input("abc").is_err());
    }

    #[core::prelude::v1::test]
    fn effective_router_config_prefers_builtin_and_falls_back_to_legacy() {
        let builtin = RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "smart".into(),
                strategy: "random".into(),
                ..RouterRouteDto::default()
            }],
            default_route: Some("smart".into()),
            ..RouterConfigDto::default()
        };
        let decision_cfg = serde_json::json!({
            "enabled": true,
            "kind": "systemone",
            "model": "jev-latest"
        });
        let legacy = serde_json::json!({
            "routes": [
                {
                    "name": "old",
                    "strategy": "failover",
                    "decision": decision_cfg,
                    "candidates": [{
                        "id": "old-cand",
                        "description": "Legacy candidate",
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o"
                    }]
                },
                {
                    "name": "baidu/ernie-5.5-flash-preview",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [{
                        "plugin": "provider-zenmux",
                        "provider": "zenmux-builder",
                        "model": "baidu/ernie-5.5-flash-preview"
                    }]
                }
            ],
            "default_route": "old"
        });
        assert_eq!(
            effective_router_config(&builtin, &legacy)
                .default_route
                .as_deref(),
            Some("smart")
        );
        let fallback = effective_router_config(&RouterConfigDto::default(), &legacy);
        assert_eq!(fallback.default_route.as_deref(), Some("old"));
        assert_eq!(fallback.routes.len(), 2);
        assert!(!fallback.routes[0].auto_discovered);
        assert!(fallback.routes[1].auto_discovered);
        assert_eq!(fallback.routes[0].decision.as_ref(), Some(&decision_cfg));
        assert_eq!(
            fallback.routes[0].candidates[0].id.as_deref(),
            Some("old-cand")
        );
        assert_eq!(
            fallback.routes[0].candidates[0].description.as_deref(),
            Some("Legacy candidate")
        );
    }

    #[core::prelude::v1::test]
    fn collect_policy_tools_excludes_uninstalled_canonical_tools_and_preserves_overrides() {
        use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};

        // Empty installation + empty overrides -> NO hardcoded Claude Code / Codex / Pi / DSH.
        let empty = collect_policy_tools_from_parts(&[], &[], &ModelPolicyDto::default());
        assert!(empty.is_empty());

        let rows = vec![
            LiveAgentRow {
                plugin_id: "agent-pi".into(),
                name: "Pi Adapter".into(),
                version: "1.0.2".into(),
                active: true,
                detected: true,
                binary_path: Some("/usr/local/bin/pi".into()),
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
            LiveAgentRow {
                plugin_id: "agent-claude".into(),
                name: "Claude Code Adapter".into(),
                version: "1.0.2".into(),
                active: true,
                detected: false,
                binary_path: None,
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
            LiveAgentRow {
                plugin_id: "agent-codex".into(),
                name: "Codex Adapter".into(),
                version: "1.0.2".into(),
                active: false,
                detected: false,
                binary_path: None,
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
            LiveAgentRow {
                plugin_id: "agent-mytool".into(),
                name: "MyTool Adapter".into(),
                version: "1.0.0".into(),
                active: true,
                detected: true,
                binary_path: Some("/usr/local/bin/mytool".into()),
                last_snapshot: None,
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy::default(),
            },
        ];
        let mut policy = ModelPolicyDto::default();
        policy
            .per_agent_reasoning_effort
            .insert("zed".into(), "high".into());

        let tools =
            collect_policy_tools_from_parts(&rows, &["codex".into(), "claude".into()], &policy);
        let ids: Vec<&str> = tools.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["mytool", "pi", "zed"]);
        assert_eq!(tools[0].label, "MyTool");
        assert!(tools[0].detected);
        assert_eq!(tools[1].label, "Pi");
        assert!(tools[1].detected);
        assert_eq!(tools[2].label, "Zed");
        assert!(!tools[2].detected);
    }

    #[core::prelude::v1::test]
    fn routing_partition_default_order_and_reasoning_labels_are_clean() {
        let mut routes = vec![RouterRouteDto {
            name: "smart-custom".into(),
            auto_discovered: false,
            ..RouterRouteDto::default()
        }];
        for i in 0..200 {
            routes.push(RouterRouteDto {
                name: format!("zenmux/auto-{i:03}"),
                auto_discovered: true,
                ..RouterRouteDto::default()
            });
        }
        let (custom, auto) = partition_router_routes(&routes);
        assert_eq!(custom.len(), 1);
        assert_eq!(auto.len(), 200);

        let ordered = ordered_default_route_candidates(&custom, &auto, "");
        assert_eq!(ordered.len(), 201);
        assert_eq!(ordered[0].0.name, "smart-custom");
        assert!(!ordered[0].1);
        assert_eq!(ordered[200].0.name, "zenmux/auto-199");
        assert!(ordered[200].1);

        let filtered = ordered_default_route_candidates(&custom, &auto, "auto-199");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0.name, "zenmux/auto-199");

        assert_eq!(
            resolve_routing_section(RoutingSection::Pipeline, false),
            RoutingSection::ModelPolicy
        );
        assert_eq!(
            resolve_routing_section(RoutingSection::Pipeline, true),
            RoutingSection::Pipeline
        );

        let effort_labels: Vec<&str> = REASONING_EFFORT_OPTIONS.iter().map(|(l, _)| *l).collect();
        assert_eq!(
            effort_labels,
            vec![
                "默认", "off", "minimal", "low", "medium", "high", "xhigh", "max"
            ]
        );
        assert_eq!(effort_option_index(None), 0);
        assert_eq!(effort_option_index(Some("off")), 1);
        assert_eq!(effort_option_index(Some("none")), 1);
        assert_eq!(effort_option_index(Some("minimal")), 2);
        assert_eq!(effort_option_index(Some("low")), 3);
        assert_eq!(effort_option_index(Some("medium")), 4);
        assert_eq!(effort_option_index(Some("high")), 5);
        assert_eq!(effort_option_index(Some("xhigh")), 6);
        assert_eq!(effort_option_index(Some("max")), 7);
        assert_eq!(GLOBAL_CTX_PRESETS.len(), TOOL_CTX_PRESETS.len());
        assert!(GLOBAL_CTX_PRESETS.iter().any(|(l, _)| *l == "200K"));
        assert!(TOOL_CTX_PRESETS.iter().any(|(l, _)| *l == "256K"));
    }

    #[core::prelude::v1::test]
    fn provider_search_matches_provider_and_discovered_models() {
        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-acme".into(),
            provider_id: "acme".into(),
            name: "Acme Cloud".into(),
            ..ProviderCapabilityInfo::default()
        };
        let entry = ProviderModelsEntry {
            plugin_id: "provider-acme".into(),
            provider_id: "acme".into(),
            models: vec![ProviderModelItem {
                id: "claude-sonnet-4-5".into(),
                name: "Claude Sonnet 4.5".into(),
                ..ProviderModelItem::default()
            }],
            ..ProviderModelsEntry::default()
        };
        let (ok_prov, hits_prov) = provider_matches_search(&cap, Some(&entry), "acme");
        assert!(ok_prov);
        assert!(hits_prov.is_empty());

        let (ok_mod, hits_mod) = provider_matches_search(&cap, Some(&entry), "sonnet");
        assert!(ok_mod);
        assert_eq!(hits_mod, vec!["claude-sonnet-4-5".to_string()]);

        let (ok_miss, _) = provider_matches_search(&cap, Some(&entry), "gemini");
        assert!(!ok_miss);
    }

    fn healthy_key(id: u64) -> PoolKeyStatus {
        PoolKeyStatus {
            id,
            label: "main".into(),
            masked: "sk-••••1234".into(),
            health: "healthy".into(),
            cooldown_secs: None,
            weight: 1,
            priority: 0,
        }
    }

    fn sample_nine_provider_caps() -> Vec<ProviderCapabilityInfo> {
        vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel".into(),
                name: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                name: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                auth: vec!["api_key".into(), "bigmodel".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-zai".into(),
                name: "Z.ai GLM Pay As You Go (Global)".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-zai-coding".into(),
                name: "Z.ai GLM Coding Plan (Global)".into(),
                auth: vec!["api_key".into(), "zai".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-global".into(),
                name: "MiniMax (Global)".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                name: "MiniMax (China)".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-opendesign".into(),
                provider_id: "opendesign".into(),
                name: "Open Design".into(),
                auth: vec!["api_key".into(), "opendesign".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                name: "ZenMux Builder Plan".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-payg".into(),
                name: "ZenMux Pay As You Go".into(),
                auth: vec!["api_key".into()],
                ..ProviderCapabilityInfo::default()
            },
        ]
    }

    #[core::prelude::v1::test]
    fn provider_groups_collapse_nine_variants_into_four_brands_with_clean_plans_and_regions() {
        let caps = sample_nine_provider_caps();
        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm-bigmodel-coding".into(),
                strategy: "round_robin".into(),
                keys: vec![healthy_key(1)],
            },
            PoolStatus {
                plugin: "provider-minimax".into(),
                pool: "minimax-cn".into(),
                strategy: "round_robin".into(),
                keys: vec![healthy_key(2)],
            },
            PoolStatus {
                plugin: "provider-opendesign".into(),
                pool: "opendesign".into(),
                strategy: "round_robin".into(),
                keys: vec![healthy_key(3)],
            },
            PoolStatus {
                plugin: "provider-zenmux".into(),
                pool: "zenmux-builder".into(),
                strategy: "round_robin".into(),
                keys: vec![healthy_key(4)],
            },
        ];
        let models = vec![ProviderModelsEntry {
            plugin_id: "provider-glm".into(),
            provider_id: "glm-bigmodel-coding".into(),
            models: vec![
                ProviderModelItem {
                    id: "glm-5.4".into(),
                    name: "GLM-5.4".into(),
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "glm-4.5".into(),
                    name: "GLM-4.5".into(),
                    enabled: false,
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }];

        let groups = build_provider_groups(
            &caps,
            &keypools,
            &models,
            &BTreeMap::new(),
            None,
            &Value::Null,
            "",
        );
        assert_eq!(groups.len(), 4);

        let glm = groups
            .iter()
            .find(|g| g.plugin_id == "provider-glm")
            .expect("glm group");
        assert_eq!(glm.title, "Zhipu / Z.ai GLM");
        assert_eq!(glm.total_variants, 4);
        assert_eq!(glm.connected_variants, 1);
        assert_eq!(glm.enabled_models, 1);
        assert_eq!(glm.total_models, 2);
        // Connected plan sorted first with cleanly factored plan title & region badge.
        assert_eq!(glm.variants[0].cap.provider_id, "glm-bigmodel-coding");
        assert_eq!(glm.variants[0].plan_title, "Coding Plan");
        assert_eq!(
            glm.variants[0].region_badge.as_deref(),
            Some("CN · BigModel")
        );
        assert_eq!(glm.regions, vec!["CN · BigModel", "Global · Z.ai"]);
        assert_eq!(filter_group_variants_by_region(glm, 0).len(), 4);
        assert_eq!(filter_group_variants_by_region(glm, 1).len(), 2);
        assert_eq!(filter_group_variants_by_region(glm, 2).len(), 2);

        let minimax = groups
            .iter()
            .find(|g| g.plugin_id == "provider-minimax")
            .expect("minimax group");
        assert_eq!(minimax.title, "MiniMax");
        assert_eq!(minimax.variants[0].plan_title, "China");
        assert_eq!(minimax.variants[1].plan_title, "Global");

        let zenmux = groups
            .iter()
            .find(|g| g.plugin_id == "provider-zenmux")
            .expect("zenmux group");
        assert_eq!(zenmux.title, "ZenMux");
        assert_eq!(zenmux.variants[0].plan_title, "Builder Plan");
        assert_eq!(zenmux.variants[1].plan_title, "Pay As You Go");

        let open_design = groups
            .iter()
            .find(|g| g.plugin_id == "provider-opendesign")
            .expect("opendesign group");
        assert_eq!(open_design.title, "Open Design");
        assert_eq!(open_design.variants.len(), 1);
        assert_eq!(open_design.variants[0].plan_title, "Open Design");
    }

    #[core::prelude::v1::test]
    fn provider_groups_handle_multi_brand_std_custom_fallbacks_and_connected_sorting() {
        let caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                name: "OpenAI".into(),
                supports_custom_instances: true,
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                name: "Anthropic".into(),
                supports_custom_instances: true,
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-acme".into(),
                plugin_name: "Acme AI Provider".into(),
                provider_id: "acme-pro".into(),
                name: "Acme AI Pro (US)".into(),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-acme".into(),
                plugin_name: "Acme AI Provider".into(),
                provider_id: "acme-std".into(),
                name: "Acme AI Standard (EU)".into(),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-mystery".into(),
                provider_id: "alpha".into(),
                name: "Alpha".into(),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-mystery".into(),
                provider_id: "beta".into(),
                name: "Beta".into(),
                ..ProviderCapabilityInfo::default()
            },
        ];
        let keypools = vec![PoolStatus {
            plugin: "provider-acme".into(),
            pool: "acme-std".into(),
            strategy: "round_robin".into(),
            keys: vec![healthy_key(10)],
        }];

        let groups = build_provider_groups(
            &caps,
            &keypools,
            &[],
            &BTreeMap::new(),
            None,
            &Value::Null,
            "",
        );
        // provider-std variants stay independent brands; dedicated plugins group cleanly.
        assert_eq!(groups.len(), 4);
        // Connected brand ("Acme AI") sorts before unconfigured brands ("Anthropic", "Mystery", "OpenAI").
        assert_eq!(groups[0].title, "Acme AI");
        assert_eq!(groups[0].connected_variants, 1);
        assert_eq!(groups[0].variants[0].plan_title, "Standard");
        assert_eq!(groups[0].variants[0].region_badge.as_deref(), Some("EU"));
        assert_eq!(groups[1].title, "Anthropic");
        assert_eq!(groups[2].title, "Mystery");
        assert_eq!(groups[3].title, "OpenAI");
    }

    #[core::prelude::v1::test]
    fn provider_groups_surface_ui_decl_optional_quota_pools_and_fallback_selection_on_search() {
        use zenpie_decl::{ConfigSchema, FieldKind, FieldSpec};

        let caps = sample_nine_provider_caps();
        let mut ui_cache = BTreeMap::new();
        ui_cache.insert(
            "provider-zenmux".to_string(),
            PluginUiDescribe {
                config_schema: Some(ConfigSchema {
                    fields: vec![FieldSpec {
                        key: "management_key".into(),
                        label: "管理密钥（可选，用于额度查询）".into(),
                        description: Some("填写后可在用量页查看订阅额度与余额".into()),
                        kind: FieldKind::Secret { pool: "mgr".into() },
                        required: false,
                        ..FieldSpec::default()
                    }],
                    ..ConfigSchema::default()
                }),
                ..PluginUiDescribe::default()
            },
        );

        let all = build_provider_groups(&caps, &[], &[], &ui_cache, None, &Value::Null, "");
        let zenmux = all
            .iter()
            .find(|g| g.plugin_id == "provider-zenmux")
            .expect("zenmux");
        assert_eq!(zenmux.extra_pools.len(), 1);
        assert_eq!(zenmux.extra_pools[0].pool, "mgr");
        assert_eq!(zenmux.extra_pools[0].purpose.as_deref(), Some("quota"));
        assert!(zenmux.extra_pools[0].optional);

        // Searching "额度" matches ZenMux via its optional quota pool label/description and
        // selection falls back cleanly from an excluded brand ("provider-minimax") to ZenMux.
        let filtered =
            build_provider_groups(&caps, &[], &[], &ui_cache, None, &Value::Null, "额度");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].plugin_id, "provider-zenmux");
        assert_eq!(
            resolve_selected_group_key(Some("provider-minimax"), &filtered),
            Some("provider-zenmux")
        );

        // Fullwidth Chinese parentheses & pre-existing stored quota keypool are also handled.
        let cjk_caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-kimi".into(),
                plugin_name: "月之暗面 Kimi".into(),
                provider_id: "kimi-cn".into(),
                name: "月之暗面 Kimi（中国区）".into(),
                ..ProviderCapabilityInfo::default()
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-kimi".into(),
                plugin_name: "月之暗面 Kimi".into(),
                provider_id: "kimi-global".into(),
                name: "月之暗面 Kimi（国际区）".into(),
                ..ProviderCapabilityInfo::default()
            },
        ];
        let existing_mgr_pool = vec![PoolStatus {
            plugin: "provider-kimi".into(),
            pool: "kimi-quota".into(),
            strategy: "round_robin".into(),
            keys: vec![healthy_key(99)],
        }];
        let cjk_groups = build_provider_groups(
            &cjk_caps,
            &existing_mgr_pool,
            &[],
            &BTreeMap::new(),
            None,
            &Value::Null,
            "",
        );
        assert_eq!(cjk_groups.len(), 1);
        assert_eq!(cjk_groups[0].title, "月之暗面 Kimi");
        assert_eq!(cjk_groups[0].variants[0].plan_title, "中国区");
        assert_eq!(cjk_groups[0].variants[1].plan_title, "国际区");
        assert_eq!(cjk_groups[0].extra_pools.len(), 1);
        assert_eq!(cjk_groups[0].extra_pools[0].pool, "kimi-quota");
    }
}
