//! `PageId::Requests` (`请求与详情`): filterable compact trace table
//! and right-side 580px trace detail drawer with Escape dismiss.

use cpui::{Align, Key, Ui};
use cpui_icons::IconName;

use super::mismatch::{trace_model_mismatch, trace_route_alias};
use super::{
    effective_gen_ms, format_duration_ms, format_timestamp_hms, format_token_count,
    normalized_trace_input_tokens,
};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, empty_state_card, floating_page_drawer_sized, hairline_h, label, mono_text,
    padded_page, page_header_bar, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::usage::context_card::ContextPreviewState;
use crate::ui::usage::trace_drawer::TraceDrawerContext;

pub(super) fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    if t.kind == "mcp" {
        return None;
    }
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms, out);
    if out > 0 && gen_ms > 0 {
        let tps = out as f64 / (gen_ms as f64 / 1000.0);
        tps.is_finite().then_some(tps)
    } else {
        None
    }
}

pub(super) fn trace_cache_hit_pct(t: &TraceRow) -> Option<u32> {
    let read = t.cache_read_tokens?;
    let denom = normalized_trace_input_tokens(t);
    if denom == 0 || read == 0 {
        return None;
    }
    Some(
        ((read as f64 / denom as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32,
    )
}

pub(super) fn trace_has_tool_call(t: &TraceRow) -> bool {
    t.kind == "mcp"
        || !t.tool_calls.is_empty()
        || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"))
}

use crate::ui::state::usage_state::strip_mcp_tool_prefix;

/// Filter out persisted or cached MCP handshake/control/discovery noise rows (delegating to
/// `ui::state::usage_state` so requests list, live flow, and tray agree on target & provider).
pub(crate) fn is_mcp_noise_trace(t: &TraceRow) -> bool {
    crate::ui::state::usage_state::is_mcp_noise_trace_row(t)
}

pub(super) fn is_mcp_noise_inflight_req(fl: &zenpie_api::InFlightRequest) -> bool {
    crate::ui::state::usage_state::is_mcp_noise_inflight(fl)
}

pub(super) fn format_inflight_target_and_tool(
    fl: &zenpie_api::InFlightRequest,
) -> (&str, Option<&str>) {
    fn clean(v: &Option<String>) -> Option<&str> {
        v.as_deref()
            .map(strip_mcp_tool_prefix)
            .filter(|s| !s.is_empty())
    }
    let (tool, model) = (clean(&fl.active_tool), clean(&fl.model));
    let target = if fl.kind == "mcp" {
        let ok = |s: &&str| crate::ui::state::usage_state::clean_mcp_tool_name(s).is_some();
        tool.filter(ok)
            .or_else(|| model.filter(ok))
            .or(tool)
            .or(model)
            .unwrap_or("—")
    } else {
        model.or(tool).unwrap_or("—")
    };
    (target, tool)
}

/// Resolve a raw agent slug (e.g. `"pi"`) to its human-friendly display label (`"Pi"`),
/// falling back to the trimmed raw string when non-empty.
pub(super) fn format_trace_agent(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" {
        return String::new();
    }
    let resolved = crate::agent_labels::resolve_agent_label(trimmed);
    if resolved.is_empty() {
        trimmed.to_string()
    } else {
        resolved
    }
}

/// Format the primary target title for a compact request row, avoiding `"MCPs · —"` or
/// duplicate `"MCPs · MCP..."` prefixes.
pub(super) fn format_trace_target_label(t: &TraceRow) -> String {
    let target = t.target.trim();
    if t.kind == "mcp" {
        let clean = strip_mcp_tool_prefix(target);
        if clean.is_empty() || clean == "—" || clean == "–" || clean == "-" {
            "MCPs".to_string()
        } else if clean.starts_with("MCP") {
            clean.to_string()
        } else {
            format!("MCPs · {clean}")
        }
    } else if target.is_empty() {
        "—".to_string()
    } else {
        target.to_string()
    }
}

pub(super) fn format_tool_calls_badge(t: &TraceRow) -> Option<String> {
    if !t.tool_calls.is_empty() {
        let total: u32 = t.tool_calls.iter().map(|c| c.count.max(1)).sum();
        let preview: Vec<&str> = t
            .tool_calls
            .iter()
            .take(2)
            .map(|c| c.name.as_str())
            .collect();
        let mut s = format!("工具 ×{total}: {}", preview.join(", "));
        if t.tool_calls.len() > 2 {
            s.push_str(&format!(" +{}", t.tool_calls.len() - 2));
        }
        return Some(s);
    }
    if t.kind != "mcp" && matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")) {
        return Some("触发工具调用".to_string());
    }
    None
}

pub(super) fn trace_status_kind(t: &TraceRow) -> Status {
    if t.status >= 400 || t.error_summary.is_some() {
        if t.status == 499 {
            Status::Warn
        } else {
            Status::Error
        }
    } else if t.cross_zone_fallback
        || trace_model_mismatch(t).is_some()
        || t.hops
            .iter()
            .any(|h| h.outcome == "failed" || h.outcome == "blocked")
    {
        Status::Warn
    } else if (200..300).contains(&t.status) {
        Status::Ok
    } else {
        Status::Idle
    }
}

pub(super) fn format_effort_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => "off".into(),
        "auto" => "自动".into(),
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReasoningBadgeTone {
    Accent,
    Muted,
    Warn,
}

/// Compact-row reasoning badge consistent with the Trace Drawer (`自动 / 默认开启` & protocol guard).
pub(super) fn format_row_reasoning_badge(t: &TraceRow) -> Option<(String, ReasoningBadgeTone)> {
    if let Some(effort) = t
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let tone = if matches!(effort.to_ascii_lowercase().as_str(), "off" | "none") {
            ReasoningBadgeTone::Muted
        } else {
            ReasoningBadgeTone::Accent
        };
        return Some((format!("思考: {}", format_effort_label(effort)), tone));
    }
    if super::trace_drawer::has_disabled_thinking_warning(t) {
        return Some(("思考: 已自动关闭".into(), ReasoningBadgeTone::Warn));
    }
    if t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed {
        return Some(("思考: 自动".into(), ReasoningBadgeTone::Muted));
    }
    None
}

pub(super) fn format_protocol_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "images_generations" => return "OpenAI Images".into(),
        "images_edits" => return "OpenAI Image Edit".into(),
        "videos" => return "OpenAI Videos".into(),
        "mcp" => return "MCP".into(),
        _ => {}
    }
    match crate::agent_sync::normalize_protocol(trimmed).as_str() {
        "openai_chat" => "OpenAI Chat".into(),
        "openai_responses" => "OpenAI Responses".into(),
        "anthropic" => "Anthropic Messages".into(),
        "gemini" => "Google Gemini".into(),
        "embeddings" => "Embeddings".into(),
        "rerank" => "Rerank".into(),
        "systemone" => "SystemOne".into(),
        other => other.to_string(),
    }
}

pub(crate) fn format_trace_protocol(t: &TraceRow) -> Option<String> {
    let inbound = t
        .protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    let upstream = t
        .upstream_protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    match (inbound, upstream, t.translated) {
        (Some(a), Some(b), true) if a != b => Some(format!("{a} → {b}")),
        (Some(a), Some(b), _) if a != b => Some(format!("{a} → {b}")),
        (Some(a), _, _) => Some(a),
        (None, Some(b), _) => Some(b),
        (None, None, _) => None,
    }
}

/// Resolve `(context_window, supports_reasoning)` metadata for a selected trace from `detailed_models`.
pub(in crate::ui) fn trace_model_window_and_reasoning(
    selected_trace: Option<&TraceRow>,
    detailed_models: &[zenpie_api::InferenceModelItem],
) -> (Option<u64>, Option<bool>) {
    let selected_model_meta = selected_trace.and_then(|tr| {
        let find_meta = |cand: &str| {
            let c = cand.trim();
            if c.is_empty() {
                return None;
            }
            detailed_models.iter().find(|m| {
                m.id == c || m.id.ends_with(&format!("/{c}")) || c.ends_with(&format!("/{}", m.id))
            })
        };
        tr.actual_model
            .as_deref()
            .and_then(find_meta)
            .or_else(|| find_meta(&tr.target))
    });
    let context_window = selected_model_meta
        .and_then(|m| m.limit.as_ref())
        .and_then(|l| l.context);
    let supports_reasoning = selected_model_meta
        .map(|m| !m.reasoning_efforts.is_empty() || m.default_reasoning_effort.is_some());
    (context_window, supports_reasoning)
}

impl ShellView {
    /// Render `PageId::Requests` (`请求与详情`) with trace list and detail drawer.
    pub(super) fn live_requests_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide_accounts = self.hide_accounts();

        // Escape dismisses the right-side trace detail drawer when no modal overlay is open.
        let has_selected = self
            .live
            .as_ref()
            .and_then(|l| l.selected_trace_id.as_ref())
            .is_some();
        if has_selected && !self.palette_open && !self.remote_sheet_open && ui.take_key(Key::Escape)
        {
            self.select_trace(None);
        }

        let mut req_filter = ui.local("requests-filter", || 0usize);
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let visible_total = live
            .traces
            .iter()
            .filter(|t| !is_mcp_noise_trace(t))
            .count();
        let filter_options = [
            format!("全部 ({visible_total})"),
            "模型对话".to_string(),
            "工具调用".to_string(),
            "异常".to_string(),
        ];

        let filtered_indices: Vec<usize> = live
            .traces
            .iter()
            .enumerate()
            .filter(|(_, t)| !is_mcp_noise_trace(t))
            .filter(|(_, t)| match req_filter {
                1 => t.kind != "mcp",
                2 => trace_has_tool_call(t),
                3 => {
                    t.status >= 400
                        || t.error_summary.is_some()
                        || trace_model_mismatch(t).is_some()
                }
                _ => true,
            })
            .map(|(i, _)| i)
            .collect();

        let selected_id = live.selected_trace_id.as_deref();
        let selected_trace = selected_id.and_then(|id| {
            live.traces
                .iter()
                .find(|t| t.request_id == id && !is_mcp_noise_trace(t))
        });
        let (selected_context_window, selected_supports_reasoning) =
            trace_model_window_and_reasoning(selected_trace, &live.detailed_models);
        let usage_unavailable = live.usage.is_plugin_unavailable();
        let visible_inflight: Vec<&zenpie_api::InFlightRequest> = live
            .usage
            .inflight
            .iter()
            .filter(|fl| !fl.phase.is_terminal() && !is_mcp_noise_inflight_req(fl))
            .collect();
        let inflight_count = visible_inflight.len();

        let mut next_selected: Option<Option<String>> = None;
        let mut copy_req_id: Option<String> = None;
        let mut open_usage_marketplace = false;
        let mut clear_usage_clicked = false;
        let mut fetch_preview: Option<(String, Option<String>, Option<String>)> = None;
        let mut updated_card_state = None;
        let has_traces = visible_total > 0;

        ui.column().fill().overflow_hidden().children(|ui| {
            // Full-width page body: header + scrollable trace table
            padded_page(ui).gap(12.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "请求与详情",
                    Some("点击任意一条请求，在右侧查看完整模型路线、上下文构成、Token 明细与转发路径"),
                    |_| {},
                );

                // Filter toolbar row below header: segmented filter left, contextual clear action right (matching Plugins page).
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        if let Some(picked) = segmented_control(ui, &p, &filter_options, req_filter)
                        {
                            req_filter = picked;
                        }
                        if has_traces
                            && !usage_unavailable
                            && ui.button("清空记录").ghost().clicked()
                        {
                            clear_usage_clicked = true;
                        }
                    });

                scroll_column(ui).gap(14.0).children(|ui| {
                    if inflight_count > 0 {
                        tonal_section(ui, &p).p(12.0).gap(6.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    status_pill(
                                        ui,
                                        &p,
                                        Status::Ok,
                                        format!("实时处理中 · {inflight_count} 条"),
                                    );
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        "完成后将自动归档至下方请求列表",
                                    );
                                });
                            for fl in visible_inflight.iter().copied().take(4) {
                                let phase_lbl = match fl.phase {
                                    zenpie_api::RequestPhase::Routing => "连接中",
                                    zenpie_api::RequestPhase::Thinking => "思考中",
                                    zenpie_api::RequestPhase::ToolCalling => "调用工具",
                                    zenpie_api::RequestPhase::Answering => "回答中",
                                    zenpie_api::RequestPhase::Cancelled => "已取消",
                                    _ => "处理中",
                                };
                                let agent = fl
                                    .agent
                                    .as_deref()
                                    .map(format_trace_agent)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| "直接调用".into());
                                let (model, clean_tool) = format_inflight_target_and_tool(fl);
                                let detail_txt = match clean_tool {
                                    Some(tool) => format!("{phase_lbl} · {tool}"),
                                    None => match fl.output_tokens_est {
                                        Some(toks) if toks > 0 => {
                                            format!("{phase_lbl} · {toks} tok")
                                        }
                                        _ => phase_lbl.to_string(),
                                    },
                                };
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            format!("{agent} → {model}"),
                                        )
                                        .truncate();
                                        label(ui, type_scale::CAPTION, p.accent_text(), detail_txt)
                                            .tabular_nums(true);
                                    });
                            }
                        });
                    }

                    if filtered_indices.is_empty() {
                        if usage_unavailable && visible_total == 0 {
                            empty_state_card(
                                ui,
                                &p,
                                IconName::FileText,
                                "未启用用量与请求记录插件",
                                "安装并启用「用量记录与上下文分析」插件，即可持久化查看历史请求追踪、8 分区上下文窗口拆解与费用统计。",
                                |ui| {
                                    if ui.button("前往插件市场安装").primary().clicked() {
                                        open_usage_marketplace = true;
                                    }
                                },
                            );
                        } else {
                            empty_state_card(
                                ui,
                                &p,
                                IconName::FileText,
                                if visible_total == 0 {
                                    "暂无请求记录"
                                } else {
                                    "当前筛选下暂无匹配请求"
                                },
                                if visible_total == 0 {
                                    "当 AI 工具通过 ZenPie 发起对话或工具调用时，记录会实时出现在这里。"
                                } else {
                                    "切换上方筛选条件即可查看其余请求记录。"
                                },
                                |_| {},
                            );
                        }
                    } else {
                        tonal_section(ui, &p).children(|ui| {
                            for (row_idx, trace_idx) in
                                filtered_indices.iter().take(120).copied().enumerate()
                            {
                                let t = &live.traces[trace_idx];
                                let selected = selected_id == Some(t.request_id.as_str());
                                if row_idx > 0 {
                                    hairline_h(ui, &p);
                                }
                                if render_request_compact_row(ui, &p, row_idx, t, selected) {
                                    next_selected = Some(Some(t.request_id.clone()));
                                }
                            }
                        });
                    }
                });
            });

            // Right-side 580px floating trace detail drawer (overlaps page without squeezing)
            if let Some(trace) = selected_trace {
                let mut card_state = live.usage.context_card.clone();
                let drawer = floating_page_drawer_sized(ui, &p, 580.0, 0.0, 1.0, |ui| {
                    super::trace_drawer::render_trace_drawer(
                        ui,
                        &p,
                        trace,
                        hide_accounts,
                        Some(TraceDrawerContext {
                            detail: live.usage.detail.as_ref(),
                            detail_loading: live.usage.detail_loading,
                            context_window: selected_context_window,
                            supports_reasoning: selected_supports_reasoning,
                            card_state: &mut card_state,
                        }),
                    )
                });
                if drawer.inner.close_clicked || drawer.outside_clicked {
                    next_selected = Some(None);
                }
                if let Some(id) = drawer.inner.copy_request_id {
                    copy_req_id = Some(id);
                }
                if let Some(req) = drawer.inner.fetch_preview {
                    fetch_preview = Some(req);
                }
                updated_card_state = Some(card_state);
            }
        });

        ui.local_mut("requests-filter", || 0usize, |slot| *slot = req_filter);

        if let Some(card_state) = updated_card_state
            && let Some(live) = &mut self.live
        {
            live.usage.context_card = card_state;
        }

        if open_usage_marketplace {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Observer);
        }
        if clear_usage_clicked && let Some(live) = &mut self.live {
            live.selected_trace_id = None;
            live.usage.clear_trace_detail();
            let _ = live.tx.send(Command::ClearUsageHistory);
        }
        if let Some((request_id, kind, item_name)) = fetch_preview
            && let Some(live) = &mut self.live
        {
            live.usage.context_card.preview = ContextPreviewState::Loading;
            let _ = live.tx.send(Command::LoadTracePreview {
                request_id,
                kind,
                item_name,
            });
        }
        if let Some(sel) = next_selected {
            self.select_trace(sel);
        }
        if let Some(req_id) = copy_req_id {
            ui.copy_text(&req_id);
            if let Some(live) = &mut self.live {
                live.message = Some("已复制请求编号到剪贴板".into());
            }
            self.push_toast("已复制请求编号到剪贴板", false);
        }
    }
}

fn render_request_compact_row(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    idx: usize,
    t: &TraceRow,
    selected: bool,
) -> bool {
    let st = trace_status_kind(t);
    let hover_bg = state_layer_hover(p, selected);
    let route_alias = trace_route_alias(t);
    let mismatch = trace_model_mismatch(t);
    let tool_badge = format_tool_calls_badge(t);

    let latency_tps = match trace_output_tps(t) {
        Some(tps) if tps >= 10.0 => {
            format!("{} · {:.0} tok/s", format_duration_ms(t.total_ms), tps)
        }
        Some(tps) => format!("{} · {:.1} tok/s", format_duration_ms(t.total_ms), tps),
        None => format_duration_ms(t.total_ms),
    };
    let status_fg = if (200..300).contains(&t.status) {
        p.ok
    } else if t.status >= 500 {
        p.error
    } else if t.status >= 400 {
        p.warn
    } else {
        p.text_secondary
    };

    let mut meta_parts: Vec<String> = Vec::new();
    if let Some(hms) = format_timestamp_hms(t.started_at_ms) {
        meta_parts.push(hms);
    }
    let agent_lbl = format_trace_agent(&t.agent);
    if !agent_lbl.is_empty() {
        meta_parts.push(agent_lbl);
    }
    if let Some(proto) = format_trace_protocol(t) {
        meta_parts.push(proto);
    }
    if t.input_tokens.is_some() || t.output_tokens.is_some() {
        let mut tok = format!(
            "{} 入 / {} 出",
            t.input_tokens
                .map_or_else(|| "0".into(), format_token_count),
            t.output_tokens
                .map_or_else(|| "0".into(), format_token_count)
        );
        if let Some(r) = t.reasoning_tokens.filter(|&v| v > 0) {
            tok.push_str(&format!("（含 {} 思考）", format_token_count(r)));
        } else if t.reasoning_observed {
            tok.push_str("（含思考）");
        }
        meta_parts.push(tok);
    }
    match (
        trace_cache_hit_pct(t),
        t.cache_write_tokens.filter(|&v| v > 0),
    ) {
        (Some(pct), Some(cw)) => {
            meta_parts.push(format!("缓存 {pct}% · 写入 {}", format_token_count(cw)));
        }
        (Some(pct), None) => {
            meta_parts.push(format!("缓存 {pct}%"));
        }
        (None, Some(cw)) => {
            meta_parts.push(format!("缓存写入 {}", format_token_count(cw)));
        }
        (None, None) => {}
    }
    if let Some(ttft) = t.ttft_ms {
        meta_parts.push(format!("首字 {}", format_duration_ms(ttft)));
    }

    let mut clicked = false;
    ui.key(("req-row", idx, &t.request_id), |ui| {
        let (_, resp) = ui
            .column()
            .w_fill()
            .min_h(56.0)
            .px(16.0)
            .py(10.0)
            .justify_center()
            .gap(4.0)
            .when(selected, |d| {
                d.bg(c_alpha(
                    p.primary_container(),
                    if p.is_dark() { 0.55 } else { 0.62 },
                ))
            })
            .hover(|s| s.bg(hover_bg))
            .children_with_response(|ui| {
                // Line 1: target + badges on left, fixed-width latency + status + chevron on right
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .flex_wrap()
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                dot(ui, p, st);
                                let target_label = format_trace_target_label(t);
                                label(
                                    ui,
                                    type_scale::BODY,
                                    if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_primary
                                    },
                                    target_label,
                                )
                                .font_weight(weight(600));

                                if let Some(alias_target) = &route_alias {
                                    let (badge_bg, badge_fg) = if t.kind == "mcp" {
                                        (
                                            c_alpha(
                                                p.accent,
                                                if p.is_dark() { 0.18 } else { 0.11 },
                                            ),
                                            if selected {
                                                p.on_primary_container()
                                            } else {
                                                p.accent_text()
                                            },
                                        )
                                    } else {
                                        (
                                            c(p.surface_container_high()),
                                            if selected {
                                                p.on_primary_container()
                                            } else {
                                                p.text_secondary
                                            },
                                        )
                                    };
                                    ui.row()
                                        .px(6.0)
                                        .py(1.0)
                                        .rounded(5.0)
                                        .bg(badge_bg)
                                        .items_center()
                                        .children(|ui| {
                                            ui.text(format!("→ {alias_target}"))
                                                .text_size(12.0)
                                                .font_weight(weight(500))
                                                .text_color(c(badge_fg));
                                        });
                                }

                                if let Some(mm) = &mismatch {
                                    status_pill(
                                        ui,
                                        p,
                                        Status::Warn,
                                        format!("实际返回 {}", mm.served),
                                    );
                                }

                                if !t.provider.is_empty() && t.provider != "—" {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if selected {
                                            p.on_primary_container()
                                        } else {
                                            p.text_secondary
                                        },
                                        &t.provider,
                                    );
                                }

                                if let Some((badge_text, tone)) = format_row_reasoning_badge(t) {
                                    let fg = if selected {
                                        p.on_primary_container()
                                    } else {
                                        match tone {
                                            ReasoningBadgeTone::Accent => p.accent_text(),
                                            ReasoningBadgeTone::Muted => p.text_secondary,
                                            ReasoningBadgeTone::Warn => p.warn,
                                        }
                                    };
                                    label(ui, type_scale::SUB, fg, badge_text);
                                }

                                if let Some(badge) = &tool_badge {
                                    ui.row()
                                        .px(6.0)
                                        .py(1.0)
                                        .rounded(5.0)
                                        .bg(c_alpha(
                                            p.accent,
                                            if p.is_dark() { 0.18 } else { 0.11 },
                                        ))
                                        .items_center()
                                        .children(|ui| {
                                            ui.text(badge)
                                                .text_size(11.5)
                                                .font_weight(weight(500))
                                                .text_color(c(if selected {
                                                    p.on_primary_container()
                                                } else {
                                                    p.accent_text()
                                                }));
                                        });
                                }
                            });

                        // Right tabular columns (non-truncating across 100%-125% text scale)
                        ui.row().items_center().gap(10.0).children(|ui| {
                            ui.row().min_w(140.0).justify_end().children(|ui| {
                                ui.text(&latency_tps)
                                    .mono()
                                    .tabular_nums(true)
                                    .text_size(12.0)
                                    .font_weight(weight(500))
                                    .text_align(Align::End)
                                    .text_color(c(if selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_primary
                                    }));
                            });

                            ui.row()
                                .min_w(46.0)
                                .px(7.0)
                                .py(1.0)
                                .rounded_full()
                                .center()
                                .bg(c_alpha(status_fg, if p.is_dark() { 0.16 } else { 0.10 }))
                                .children(|ui| {
                                    if t.status == 499 {
                                        ui.text("已取消")
                                            .text_size(12.0)
                                            .font_weight(weight(600))
                                            .text_color(c(status_fg));
                                    } else {
                                        ui.text(t.status)
                                            .mono()
                                            .tabular_nums(true)
                                            .text_size(12.0)
                                            .font_weight(weight(600))
                                            .text_color(c(status_fg));
                                    }
                                });

                            ui.row().w(14.0).justify_end().children(|ui| {
                                ui.icon(IconName::ChevronRight)
                                    .size(14.0)
                                    .text_color(c(p.text_tertiary()));
                            });
                        });
                    });

                // Line 2: wrapping monospace metadata strip (protocol conversion, tokens, cache, TTFT)
                if !meta_parts.is_empty() {
                    let meta_fg = if selected {
                        p.on_primary_container()
                    } else {
                        p.text_secondary
                    };
                    let sep_fg = if selected {
                        p.on_primary_container()
                    } else {
                        p.text_tertiary()
                    };
                    ui.row()
                        .w_fill()
                        .pl(15.0)
                        .flex_wrap()
                        .items_center()
                        .gap(6.0)
                        .children(|ui| {
                            for (i, part) in meta_parts.iter().enumerate() {
                                if i > 0 {
                                    mono_text(ui, sep_fg, "·");
                                }
                                mono_text(ui, meta_fg, part).tabular_nums(true);
                            }
                        });
                }
            });
        pointer_on_hover(ui, &resp);
        clicked = resp.clicked();
    });
    clicked
}
