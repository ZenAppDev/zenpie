//! Google Material 3 live pages for:
//! - `模型供应商` (`PageId::Providers`, `models_tab == 0`): calm header, live search, network-zone
//!   filter, stacked tonal provider rows with key/model counts, generic multi-key-pool sheet,
//!   520px per-provider model enable/disable selector, custom interfaces, remote peers, and
//!   inactive provider activation;
//! - `路由与限制` (`PageId::Routing`, `models_tab == 1`): global & per-AI-tool context window cap
//!   and default reasoning effort policy (`Command::SaveModelPolicy`), built-in default model /
//!   routes / aliases (`Command::SaveRouterConfig`), automatic protocol conversion status & mode
//!   (`Command::SaveProtocol`), and optional request middleware ordering (`Command::SavePipeline`).

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    MiddlewareErrorPolicy, ModelPolicyDto, NetworkZone, PeerHealth, PeerInfo, PipelineSurface,
    PoolKeyStatus, PoolStatus, ProtocolConfig, ProtocolLossyMode, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelFetchStatus, ProviderModelsEntry, RouterCandidateDto,
    RouterConfigDto, RouterRouteDto,
};

use super::components::{
    c, dot, empty_state_card, mask_account, metric_text, mono, page_header_bar, scroll_column,
    section_divider, section_heading, status_color, text, tonal_section, weight,
};
use super::key_sheet::{
    KeyPoolOption, RouteCatalog, RouteModelOption, RoutePeerOption, RouteProviderOption,
    effective_extra_pools, format_context_tokens, format_protocols_line, open_add_key_sheet,
    open_edit_key_sheet, open_provider_keys_sheet, open_provider_login_sheet,
    open_provider_models_sheet, open_provider_std_instance_sheet, open_router_alias_sheet,
    open_router_route_sheet, router_config_to_legacy_settings,
};
use super::motion::state_layer_hover;
use super::state::{LiveMatrix, pipeline_status_to_config};
use super::*;
use crate::hub::{router_aliases_from_settings, router_routes_from_settings};
use crate::plugins::InstalledPluginRow;
use crate::session::Command;

// =========================================================================
// Pure data helpers & global UI view cache (keeps ShellView untouched)
// =========================================================================

#[derive(Default)]
struct ModelsUiGlobal {
    provider_search_query: String,
    provider_search_view: Option<Entity<ProviderSearchBarView>>,
    policy_panel_view: Option<Entity<ModelPolicyPanelView>>,
}

impl Global for ModelsUiGlobal {}

struct ProviderSearchBarView {
    shell: WeakEntity<ShellView>,
    input: Option<Entity<InputState>>,
    _sub: Option<Subscription>,
}

impl Render for ProviderSearchBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.input.is_none() {
            let existing = cx
                .try_global::<ModelsUiGlobal>()
                .map(|g| g.provider_search_query.clone())
                .unwrap_or_default();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索供应商或模型…")
                    .default_value(existing)
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if !cx.has_global::<ModelsUiGlobal>() {
                        cx.set_global(ModelsUiGlobal::default());
                    }
                    cx.global_mut::<ModelsUiGlobal>().provider_search_query = val;
                    if let Some(shell) = this.shell.upgrade() {
                        shell.update(cx, |_, cx| cx.notify());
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
                            if cx.has_global::<ModelsUiGlobal>() {
                                cx.global_mut::<ModelsUiGlobal>()
                                    .provider_search_query
                                    .clear();
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |_, cx| cx.notify());
                            }
                            cx.notify();
                        })),
                )
            })
    }
}

/// Canonical AI tool definition for per-tool context cap & reasoning effort overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PolicyToolRow {
    id: String,
    label: String,
    detected: bool,
}

const CANONICAL_TOOLS: [(&str, &str); 6] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
    ("zed", "Zed"),
    ("pi", "Pi"),
    ("dsh", "DSH"),
];

const GLOBAL_CTX_PRESETS: [(&str, Option<u64>); 5] = [
    ("不限制", None),
    ("128K", Some(131_072)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const TOOL_CTX_PRESETS: [(&str, Option<u64>); 5] = [
    ("继承全局", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const REASONING_EFFORT_OPTIONS: [(&str, Option<&str>); 7] = [
    ("跟随默认", None),
    ("关闭", Some("off")),
    ("浅", Some("low")),
    ("中", Some("medium")),
    ("深", Some("high")),
    ("极深", Some("xhigh")),
    ("最高", Some("max")),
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
        "minimal" | "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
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

fn collect_policy_tools(live: &LiveMatrix) -> Vec<PolicyToolRow> {
    let mut detected_map: BTreeMap<String, String> = BTreeMap::new();
    for row in &live.agent_rows {
        let short = row
            .plugin_id
            .strip_prefix("agent-")
            .unwrap_or(&row.plugin_id)
            .to_ascii_lowercase();
        let label = if row.name.trim().is_empty() {
            short.clone()
        } else {
            row.name.clone()
        };
        detected_map.insert(short, label);
    }
    for agent_id in &live.agents {
        let short = agent_id
            .strip_prefix("agent-")
            .unwrap_or(agent_id)
            .to_ascii_lowercase();
        detected_map.entry(short.clone()).or_insert(short);
    }

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (id, canonical_label) in CANONICAL_TOOLS {
        seen.insert(id.to_string());
        let detected = detected_map.contains_key(id);
        out.push(PolicyToolRow {
            id: id.to_string(),
            label: canonical_label.to_string(),
            detected,
        });
    }
    for (id, label) in detected_map {
        if seen.insert(id.clone()) {
            out.push(PolicyToolRow {
                id,
                label,
                detected: true,
            });
        }
    }
    for k in live
        .model_policy
        .per_agent_max_context_tokens
        .keys()
        .chain(live.model_policy.per_agent_reasoning_effort.keys())
    {
        let norm = k.trim().to_ascii_lowercase();
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(PolicyToolRow {
                id: norm.clone(),
                label: norm,
                detected: false,
            });
        }
    }
    out
}

struct ModelPolicyPanelView {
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
    fn sync_from_live(&mut self, live: &LiveMatrix, palette: Palette) {
        self.tx = live.tx.clone();
        self.palette = palette;
        self.tools = collect_policy_tools(live);
        let normalized_live = normalize_policy_dto(&live.model_policy);
        if normalized_live != self.server_policy {
            self.server_policy = normalized_live.clone();
            self.draft = normalized_live;
            self.sync_global_input_needed = true;
            self.error = None;
        }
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
                                .when(tool.detected, |d| {
                                    d.child(text(type_scale::SUB, p.text_tertiary(), "已检测"))
                                }),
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
                    .child(text(type_scale::SUB, p.text_secondary, "默认思考深度"))
                    .child(effort_track),
            );

            tools_box = tools_box.child(row);
        }

        let mut wrap = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                &p,
                IconName::Settings2,
                "最大上下文长度与默认思考深度",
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
                    .child(tools_box),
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

    if let Some(custom_plugin) = custom_instances_plugin_id(caps, providers, installed)
        && let Some(instances) = provider_std_settings
            .get("instances")
            .and_then(Value::as_array)
    {
        for inst in instances {
            let Some(id) = inst
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if seen.insert((custom_plugin.clone(), id.to_string())) {
                let label = inst
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                out.push(KeyPoolOption {
                    plugin_id: custom_plugin.clone(),
                    pool: id.to_string(),
                    label: label.to_string(),
                    key_count: key_count(&custom_plugin, id),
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
            auto_discovered: false,
            candidates: r
                .candidates
                .into_iter()
                .map(|c| RouterCandidateDto {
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

// =========================================================================
// ShellView rendering (`PageId::Providers` & `PageId::Routing`)
// =========================================================================

impl ShellView {
    /// Ensure the `ModelsUiGlobal` cache exists and return the persistent search bar view.
    fn provider_search_bar(&self, cx: &mut Context<Self>) -> Entity<ProviderSearchBarView> {
        if !cx.has_global::<ModelsUiGlobal>() {
            cx.set_global(ModelsUiGlobal::default());
        }
        if let Some(existing) = cx.global::<ModelsUiGlobal>().provider_search_view.clone() {
            return existing;
        }
        let shell = cx.entity().downgrade();
        let created = cx.new(|_| ProviderSearchBarView {
            shell,
            input: None,
            _sub: None,
        });
        cx.global_mut::<ModelsUiGlobal>().provider_search_view = Some(created.clone());
        created
    }

    /// Ensure the `ModelPolicyPanelView` entity exists and sync latest live state without notifying.
    fn model_policy_panel(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Entity<ModelPolicyPanelView> {
        if !cx.has_global::<ModelsUiGlobal>() {
            cx.set_global(ModelsUiGlobal::default());
        }
        let palette = *self.palette();
        if let Some(existing) = cx.global::<ModelsUiGlobal>().policy_panel_view.clone() {
            existing.update(cx, |panel, _| {
                panel.sync_from_live(live, palette);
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
        cx.global_mut::<ModelsUiGlobal>().policy_panel_view = Some(created.clone());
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

    fn live_providers_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let installed = live_installed_plugins(live);
        let caps = effective_provider_capabilities(live);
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
            Some("管理模型服务商密钥、账号登录与可用模型".into()),
            Some(header_actions.into_any_element()),
        );

        let search_bar = self.provider_search_bar(cx);
        let search_query = cx
            .try_global::<ModelsUiGlobal>()
            .map(|g| g.provider_search_query.clone())
            .unwrap_or_default();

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
    ) -> Stateful<Div> {
        let p = self.palette();
        let selected_zone = match self.zone_filter {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };
        let show_local = selected_zone.is_none() || selected_zone == Some(NetworkZone::Local);
        let mut list = scroll_column("live-models-scroll").gap(px(18.));

        // Compact tabular-numerals overview strip (no card cages)
        if show_local && !caps.is_empty() {
            let configured_providers = caps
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
                            "已接入供应商",
                            format!("{configured_providers} / {}", caps.len()),
                            "已配置密钥或登录的供应商".into(),
                        ))
                        .child(stat_cell(
                            1,
                            "已启用模型",
                            if total_models > 0 {
                                format!("{enabled_models} / {total_models}")
                            } else {
                                "0".into()
                            },
                            "可按供应商精细开关模型".into(),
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
            return list;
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
                        .label("前往插件管理")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Plugins);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ));
            return list;
        }

        // 1. Clean stacked Google list of Providers (56px+ rows, 1px outline_variant dividers)
        let mut owned_pools: BTreeSet<(String, String)> = BTreeSet::new();
        for cap in caps {
            owned_pools.insert((cap.plugin_id.clone(), cap.provider_id.clone()));
            for extra in effective_extra_pools(cap) {
                owned_pools.insert((cap.plugin_id.clone(), extra.pool));
            }
        }

        let filtered_caps: Vec<(&ProviderCapabilityInfo, Vec<String>)> =
            caps.iter()
                .filter_map(|cap| {
                    let entry =
                        live.provider_models.providers.iter().find(|e| {
                            e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id
                        });
                    let (matched, hit_models) = provider_matches_search(cap, entry, search_query);
                    matched.then_some((cap, hit_models))
                })
                .collect();

        if !caps.is_empty() {
            if filtered_caps.is_empty() {
                list = list.child(empty_state_card(
                    p,
                    IconName::Search,
                    "未找到匹配的供应商或模型",
                    "请尝试缩短搜索关键词，或清空搜索框查看全部供应商。",
                    None,
                ));
            } else {
                let mut rows_box = tonal_section(p).overflow_hidden();
                for (row_idx, (cap, hit_models)) in filtered_caps.iter().enumerate() {
                    let pool = live
                        .keypools
                        .iter()
                        .find(|kp| kp.plugin == cap.plugin_id && kp.pool == cap.provider_id);
                    let models_entry =
                        live.provider_models.providers.iter().find(|e| {
                            e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id
                        });
                    rows_box = rows_box.child(self.provider_row(
                        live,
                        cap,
                        pool,
                        models_entry,
                        hit_models,
                        row_idx,
                        cx,
                    ));
                }
                list = list.child(rows_box);
            }
        }

        // 2. Custom upstream interfaces (capability-driven via `supports_custom_instances`)
        if let Some(custom_pid) = custom_plugin
            && let Some(instances) = live
                .provider_std_settings
                .get("instances")
                .and_then(Value::as_array)
                .filter(|arr| !arr.is_empty())
        {
            let matching_instances: Vec<&Value> = instances
                .iter()
                .filter(|inst| {
                    let q = search_query.trim().to_ascii_lowercase();
                    if q.is_empty() {
                        return true;
                    }
                    let id = inst.get("id").and_then(Value::as_str).unwrap_or_default();
                    let label = inst.get("label").and_then(Value::as_str).unwrap_or(id);
                    let url = inst
                        .get("base_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    id.to_ascii_lowercase().contains(&q)
                        || label.to_ascii_lowercase().contains(&q)
                        || url.to_ascii_lowercase().contains(&q)
                })
                .collect();

            if !matching_instances.is_empty() {
                let mut inst_box = tonal_section(p).overflow_hidden();
                let hover_bg = state_layer_hover(p, false);
                let palette_copy = *p;
                let reduce_motion = self.reduce_motion();
                for (idx, inst) in matching_instances.iter().enumerate() {
                    let id = inst
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let label = inst
                        .get("label")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let proto = inst
                        .get("protocol")
                        .and_then(Value::as_str)
                        .unwrap_or("openai")
                        .to_string();
                    let base_url = inst
                        .get("base_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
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
                    let pid_for_edit = custom_pid.to_string();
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
                                    .child(
                                        Button::new(SharedString::from(format!("std-del-{idx}")))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .on_click(move |_, _, _| {
                                                let (reply, _) =
                                                    tokio::sync::mpsc::unbounded_channel();
                                                let _ = tx_del.send(Command::Hub {
                                                    request: Box::new(
                                                        crate::hub::Request::DeleteProviderStdInstance {
                                                            id: id_del.clone(),
                                                        },
                                                    ),
                                                    reply,
                                                });
                                            }),
                                    ),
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
                            format!("自定义接口（{}）", matching_instances.len()),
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
                                    this.goto(PageId::Plugins);
                                    cx.notify();
                                }))
                                .into_any_element(),
                        ),
                    ))
                    .child(inactive_box),
            );
        }

        list
    }

    #[allow(clippy::too_many_arguments)]
    fn provider_row(
        &self,
        live: &LiveMatrix,
        cap: &ProviderCapabilityInfo,
        pool: Option<&PoolStatus>,
        models_entry: Option<&ProviderModelsEntry>,
        hit_models: &[String],
        row_idx: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let keys: &[PoolKeyStatus] = pool.map_or(&[], |kp| kp.keys.as_slice());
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

        let display_name = if cap.name.trim().is_empty() {
            cap.provider_id.clone()
        } else {
            cap.name.clone()
        };

        // Enabled / total models summary
        let model_summary = match models_entry {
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
            _ if keys.is_empty() => "配置密钥后自动获取模型".to_string(),
            _ => "尚未获取模型列表".to_string(),
        };

        // Primary key count + generic extra_pools summary (zero hardcoded plugin IDs!)
        let extra_pools = effective_extra_pools(cap);
        let key_base = if keys.is_empty() {
            "未添加密钥".to_string()
        } else if healthy == keys.len() {
            format!("{} 把 API 密钥", keys.len())
        } else {
            format!("{} 把 API 密钥（{healthy} 正常）", keys.len())
        };
        let extra_summary = if extra_pools.len() == 1 {
            let spec = &extra_pools[0];
            let configured = live.keypools.iter().any(|kp| {
                kp.plugin == cap.plugin_id && kp.pool == spec.pool && !kp.keys.is_empty()
            });
            if configured {
                format!(" · 已配 {}", spec.label)
            } else {
                format!(" · 含 {}", spec.label)
            }
        } else if extra_pools.len() > 1 {
            let configured = extra_pools
                .iter()
                .filter(|spec| {
                    live.keypools.iter().any(|kp| {
                        kp.plugin == cap.plugin_id && kp.pool == spec.pool && !kp.keys.is_empty()
                    })
                })
                .count();
            if configured > 0 {
                format!(" · 已配 {configured}/{} 项附加密钥", extra_pools.len())
            } else {
                format!(" · 含 {} 项附加密钥", extra_pools.len())
            }
        } else {
            String::new()
        };

        let meta_line = format!("{model_summary} · {key_base}{extra_summary}");

        let search_hit_line = if !hit_models.is_empty() {
            let preview: Vec<&str> = hit_models.iter().take(3).map(String::as_str).collect();
            let suffix = if hit_models.len() > 3 {
                format!(" 等 {} 个模型", hit_models.len())
            } else {
                String::new()
            };
            Some(format!("匹配模型：{}{suffix}", preview.join("、")))
        } else {
            None
        };

        let oauth_methods = login_methods(&cap.auth);
        let supports_key = auth_supports_api_key(&cap.auth);
        let shell_for_keys = cx.entity().clone();
        let shell_for_models = cx.entity().clone();
        let tx_keys = live.tx.clone();
        let tx_models = live.tx.clone();
        let tx_login = live.tx.clone();
        let cap_for_keys = cap.clone();
        let cap_for_models = cap.clone();
        let entry_for_models = models_entry.cloned();

        let mut actions = div().flex_none().flex().items_center().gap(px(6.));
        if !oauth_methods.is_empty() {
            let pl = cap.plugin_id.clone();
            let pr = cap.provider_id.clone();
            let name = display_name.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "prov-login-{}-{}-{row_idx}",
                    cap.plugin_id, cap.provider_id
                )))
                .label("账号登录")
                .when(keys.is_empty(), |b| b.primary())
                .when(!keys.is_empty(), |b| b.ghost())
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

        actions = actions
            .child(
                Button::new(SharedString::from(format!(
                    "prov-models-{}-{}-{row_idx}",
                    cap.plugin_id, cap.provider_id
                )))
                .label("管理模型")
                .ghost()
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
            )
            .child(
                Button::new(SharedString::from(format!(
                    "prov-keys-{}-{}-{row_idx}",
                    cap.plugin_id, cap.provider_id
                )))
                .label("管理密钥")
                .when(
                    keys.is_empty() && supports_key && login_methods(&cap.auth).is_empty(),
                    |b| b.primary(),
                )
                .when(
                    !keys.is_empty() || !supports_key || !login_methods(&cap.auth).is_empty(),
                    |b| b.outline(),
                )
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

        div()
            .min_h(px(62.))
            .px(px(16.))
            .py(px(12.))
            .when(row_idx > 0, |d| {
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
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, status))
                            .child(
                                text(type_scale::BODY, p.text_primary, display_name)
                                    .font_weight(weight(600))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .when(status == Status::Error, |d| {
                                d.child(text(type_scale::SUB, p.error, "密钥异常"))
                            })
                            .when(status == Status::Warn, |d| {
                                d.child(text(type_scale::SUB, p.warn, "冷却中"))
                            }),
                    )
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
            .child(actions)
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

    fn live_routing_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let caps = effective_provider_capabilities(live);
        let router_cfg = effective_router_config(&live.router_config, &live.router_settings);
        let policy_panel = self.model_policy_panel(live, cx);

        let header = page_header_bar(
            p,
            "路由与限制",
            Some("设置上下文长度限制、AI 工具默认思考深度、默认模型与备用路线".into()),
            None,
        );

        let mut single_col = div()
            .w_full()
            .max_w(px(940.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(20.))
            // 1. 最大上下文长度与默认思考深度
            .child(policy_panel)
            .child(section_divider(p))
            // 2. 默认模型、别名与备用路线 (built-in RouterConfigDto -> Command::SaveRouterConfig)
            .child(self.routing_routes_section(live, &caps, &router_cfg, cx))
            .child(section_divider(p))
            // 3. 接口格式自动转换 (4-protocol built-in fallback / optional plugin override)
            .child(self.protocol_conversion_section(live, cx));

        // 4. 请求拦截顺序 (only shown when middleware plugins are installed)
        if !live.pipeline.middlewares.is_empty() {
            single_col = single_col
                .child(section_divider(p))
                .child(self.middleware_order_section(live, cx));
        }

        self.padded()
            .gap(px(14.))
            .child(header)
            .child(scroll_column("live-router-scroll").child(single_col))
            .into_any_element()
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
        let route_names: Vec<String> = router_cfg.routes.iter().map(|r| r.name.clone()).collect();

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
            "默认模型、别名与备用路线",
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
                            .outline()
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

        // Default model summary bar
        let mut default_bar = tonal_section(p).px(px(16.)).py(px(12.)).gap(px(8.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, "默认模型"))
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
        );

        if !router_cfg.routes.is_empty() {
            let mut quick_picks = div().flex().flex_wrap().gap(px(6.));
            for (idx, r) in router_cfg.routes.iter().take(12).enumerate() {
                let is_def = router_cfg.default_route.as_deref() == Some(r.name.as_str());
                let mut next_cfg = router_cfg.clone();
                next_cfg.default_route = Some(r.name.clone());
                quick_picks = quick_picks.child(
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
                            .font_weight(weight(if is_def {
                                600
                            } else {
                                400
                            })),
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
        }

        // Stacked routes list
        let routes_list = if router_cfg.routes.is_empty() {
            tonal_section(p).p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未自定义路线。你已开启的模型会自动可用；如需为同一模型配置多家供应商备用或轮询，可点击右上角「添加路线」。",
            ))
        } else {
            let mut box_div = tonal_section(p).overflow_hidden();
            for (idx, route) in router_cfg.routes.iter().enumerate() {
                let is_def = router_cfg.default_route.as_deref() == Some(route.name.as_str());
                let strat = route_strategy_label(&route.strategy);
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

                let tx_edit = live.tx.clone();
                let cfg_edit = router_cfg.clone();
                let legacy_edit_route = legacy_opt.clone();
                let rname = route.name.clone();
                let catalog_edit = catalog.clone();

                let mut after_del = router_cfg.clone();
                after_del.routes.remove(idx);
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

        // Aliases sub-list
        let aliases_block = if router_cfg.aliases.is_empty() {
            None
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
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("模型别名（{}）", router_cfg.aliases.len()),
                    ))
                    .child(alias_box),
            )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(header)
            .child(default_bar)
            .child(routes_list)
            .when_some(aliases_block, |d, block| d.child(block))
    }

    fn protocol_conversion_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let cfg = live.protocol.config.clone();
        let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;
        let engine_label = match live.protocol.active_plugin.as_deref() {
            None | Some("builtin") => "内置互通引擎".to_string(),
            Some(plugin_id) => format!("扩展引擎（{plugin_id}）"),
        };
        let stats_note =
            if live.protocol.translations_ok > 0 || live.protocol.translations_failed > 0 {
                if live.protocol.translations_failed > 0 {
                    format!(
                        "已转换 {} 次 · 失败 {} 次",
                        live.protocol.translations_ok, live.protocol.translations_failed
                    )
                } else {
                    format!("已转换 {} 次", live.protocol.translations_ok)
                }
            } else {
                "自动按模型格式转换请求与流式响应".to_string()
            };

        let cfg_for_seg = cfg.clone();
        let mode_ctrl = self.segmented(
            "proto-compat-mode",
            &["尽量兼容".into(), "严格校验".into()],
            usize::from(is_strict),
            move |this, idx, _, _| {
                if let Some(live) = &mut this.live {
                    let mut next = cfg_for_seg.clone();
                    next.lossy_mode = if idx == 1 {
                        ProtocolLossyMode::Strict
                    } else {
                        ProtocolLossyMode::BestEffort
                    };
                    let _ = live.tx.send(Command::SaveProtocol(next));
                }
            },
            cx,
        );

        let cfg_for_warn = cfg.clone();
        let warn_switch = Switch::new("proto-warn-header-switch")
            .checked(cfg.expose_warning_header)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(live) = &mut this.live {
                    let _ = live.tx.send(Command::SaveProtocol(ProtocolConfig {
                        expose_warning_header: *checked,
                        ..cfg_for_warn.clone()
                    }));
                }
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::ArrowRight,
                "接口格式自动转换",
                None,
            ))
            .child(
                tonal_section(p)
                    .p(px(16.))
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(dot(p, Status::Ok))
                                    .child(
                                        text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            format!("{engine_label} · OpenAI / Anthropic / Gemini 互通已就绪"),
                                        )
                                        .font_weight(weight(500)),
                                    ),
                            )
                            .child(text(type_scale::SUB, p.text_secondary, stats_note)),
                    )
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(text(type_scale::BODY, p.text_primary, "参数不兼容时的处理"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "尽量兼容会忽略目标接口不支持的参数以保证正常回答；严格校验则直接返回错误。",
                                    )),
                            )
                            .child(mode_ctrl),
                    )
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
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
                                    .child(text(type_scale::BODY, p.text_primary, "在响应头附带转换提示"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "当发生参数忽略或降级映射时，在响应头记录诊断信息方便排查。",
                                    )),
                            )
                            .child(warn_switch),
                    ),
            )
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
        let legacy = serde_json::json!({
            "routes": [{"name": "old", "strategy": "failover", "candidates": []}],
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
        assert_eq!(fallback.routes.len(), 1);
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
}
