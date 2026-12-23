use crate::ui::components::ContainerDynExt;
pub use desktop_widgets::ui::usage::requests::*;

use cpui::{Align, Ui};
use cpui_icons::IconName;

use super::mismatch::{trace_model_mismatch, trace_route_alias};
use super::{
    format_billing_mode_label, format_duration_ms, format_purpose_label, format_timestamp_hms,
    format_token_count,
};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, empty_state_card, filter_chip, hairline_h, label, mono_text, padded_page,
    page_header_bar, pointer_on_hover, scroll_column, state_layer_hover, status_pill, subtle_pill,
    surface_card, weight,
};
use crate::ui::usage::context_card::ContextPreviewState;

fn format_scoped_filter_chip(key: &str, val: &str) -> String {
    match key {
        "range" => format!(
            "时间: {}",
            super::overview::analytics::active_range_label(val)
        ),
        "purpose" => format!("用途: {}", format_purpose_label(val)),
        "billing_mode" => format!("计费: {}", format_billing_mode_label(val)),
        "agent" => format!("Agent: {}", format_trace_agent(val)),
        "provider" => format!("供应商: {val}"),
        "model" => format!("模型: {val}"),
        "route" => format!("路由: {val}"),
        "key_id" => format!("密钥: {val}"),
        "status_class" => format!("状态: {val}"),
        _ => format!("{key}: {val}"),
    }
}

impl ShellView {
    pub(super) fn live_requests_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let reduce_motion = self.reduce_motion();
        let allow_trace_escape =
            !self.palette_open && !self.remote_sheet_open && !self.update_dialog_open;

        let mut req_filter = self.requests_filter;
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let mut req_query_filter = live.usage.requests_filter.clone();
        let prev_search = req_query_filter.search.clone();
        let scoped_chips = req_query_filter.active_chips();
        let has_active_filters = !req_query_filter.is_empty();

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

        let detail_trace = live.usage.detail.as_ref().and_then(|d| d.trace.as_ref());
        let filtered_indices: Vec<usize> = live
            .traces
            .iter()
            .enumerate()
            .filter(|(_, t)| !is_mcp_noise_trace(t))
            .filter(|(_, t)| {
                let d = detail_trace.filter(|dt| dt.request_id == t.request_id);
                req_query_filter.matches_trace(t, d)
            })
            .filter(|(_, t)| match req_filter {
                1 => t.kind != "mcp" && !trace_has_tool_call(t),
                2 => trace_has_tool_call(t),
                3 => {
                    t.status >= 400
                        || t.error_summary.is_some()
                        || t.cross_zone_fallback
                        || t.hops
                            .iter()
                            .any(|h| h.outcome == "failed" || h.outcome == "blocked")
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
        let mut remove_chip_key: Option<&'static str> = None;
        let mut clear_all_filters = false;
        let has_traces = visible_total > 0;

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(12.0).show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "请求与详情",
                    Some("点击任意一条请求，在小窗口查看完整用途归因、上下文构成、Token 与费用明细"),
                    |ui| {
                        if has_traces
                            && !usage_unavailable
                            && ui.button("清空记录").ghost().clicked()
                        {
                            clear_usage_clicked = true;
                        }
                    },
                );

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .show(|ui| {
                        ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                            for (idx, opt) in filter_options.iter().enumerate() {
                                if filter_chip(ui, &p, opt, req_filter == idx).clicked() {
                                    req_filter = idx;
                                }
                            }
                        });

                        ui.row()
                            .w(272.0)
                            .h(32.0)
                            .px(11.0)
                            .gap(6.0)
                            .rounded_full()
                            .bg(c(p.surface_container))
                            .border(1.0, c_alpha(p.hairline, 0.85))
                            .items_center()
                            .show(|ui| {
                                ui.icon(IconName::Search)
                                    .size(13.0)
                                    .text_color(c(p.text_tertiary));
                                ui.text_input(&mut req_query_filter.search)
                                    .placeholder("搜索模型、Agent、供应商或编号…")
                                    .w_fill()
                                    .unframed();
                            });
                    });

                if !scoped_chips.is_empty() || has_active_filters {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap(6.0)
                        .show(|ui| {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "筛选条件");
                            for (key, val) in &scoped_chips {
                                let text = format!("{} ×", format_scoped_filter_chip(key, val));
                                if filter_chip(ui, &p, text, true).clicked() {
                                    remove_chip_key = Some(*key);
                                }
                            }
                            if ui.button("清除筛选").ghost().clicked() {
                                clear_all_filters = true;
                            }
                        });
                }

                scroll_column(ui).gap(14.0).show(|ui| {
                    if inflight_count > 0 {
                        surface_card(ui, &p).p(12.0).gap(6.0).show(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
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
                                    zenpie_api::RequestPhase::Routing => "等待响应",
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
                                    .show(|ui| {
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
                        surface_card(ui, &p).show(|ui| {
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

            if let Some(trace) = selected_trace {
                let mut card_state = live.usage.context_card.clone();
                let outcome = super::render_selected_trace_modal(
                    ui,
                    &p,
                    super::TraceModalInput {
                        modal_key: "requests-trace-modal",
                        trace,
                        hide_accounts,
                        reduce_motion,
                        allow_escape: allow_trace_escape,
                        detail: live.usage.detail.as_ref(),
                        detail_loading: live.usage.detail_loading,
                        context_window: selected_context_window,
                        supports_reasoning: selected_supports_reasoning,
                        card_state: &mut card_state,
                    },
                );
                if outcome.close {
                    next_selected = Some(None);
                }
                if let Some(id) = outcome.copy_request_id {
                    copy_req_id = Some(id);
                }
                if let Some(req) = outcome.fetch_preview {
                    fetch_preview = Some(req);
                }
                updated_card_state = Some(card_state);
            }
        });

        self.requests_filter = req_filter;

        let mut traces_query_dirty = req_query_filter.search != prev_search;
        if let Some(key) = remove_chip_key {
            req_query_filter.clear_chip(key);
            traces_query_dirty = true;
        }
        if clear_all_filters {
            req_query_filter.clear();
            traces_query_dirty = true;
        }
        if traces_query_dirty && let Some(live) = &mut self.live {
            live.usage.requests_filter = req_query_filter.clone();
            let q = if req_query_filter.is_empty() {
                zenpie_api::UsageTracesQuery::default()
            } else {
                req_query_filter.to_traces_query()
            };
            let _ = live.tx.send(Command::LoadUsageTraces(q));
        }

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
    let ws_badge = format_web_search_badge(t);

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
            .show_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .flex_wrap()
                            .items_center()
                            .gap(8.0)
                            .show(|ui| {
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
                                        .show(|ui| {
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
                                        .show(|ui| {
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

                                if let Some(badge) = &ws_badge {
                                    subtle_pill(ui, p, badge);
                                }

                                if let Some(bm) = t.billing_mode
                                    && bm != zenpie_api::BillingMode::Payg
                                {
                                    subtle_pill(ui, p, format_billing_mode_label(bm.as_str()));
                                }

                                if let Some(purpose) = t.purpose
                                    && !matches!(
                                        purpose,
                                        zenpie_api::UsagePurpose::Chat
                                            | zenpie_api::UsagePurpose::ToolUse
                                            | zenpie_api::UsagePurpose::McpTool
                                    )
                                {
                                    subtle_pill(ui, p, format_purpose_label(purpose.as_str()));
                                }
                            });

                        ui.row().items_center().gap(10.0).show(|ui| {
                            if t.kind != "mcp" {
                                let billed_usd = t.billed_cost_micros as f64 / 1_000_000.0;
                                let list_usd = t.list_cost_micros as f64 / 1_000_000.0;
                                let cost_text = if t.cost_unpriced {
                                    "未计价".to_string()
                                } else if billed_usd > 0.0 {
                                    desktop_widgets::ui::usage::format_request_usd(billed_usd)
                                } else if list_usd > 0.0 {
                                    format!(
                                        "$0 / {}",
                                        desktop_widgets::ui::usage::format_request_usd(list_usd)
                                    )
                                } else {
                                    "$0.00".to_string()
                                };
                                ui.row().min_w(88.0).justify_end().show(|ui| {
                                    ui.text(&cost_text)
                                        .mono()
                                        .tabular_nums(true)
                                        .text_size(12.0)
                                        .font_weight(weight(500))
                                        .text_align(Align::End)
                                        .text_color(c(if selected {
                                            p.on_primary_container()
                                        } else if t.cost_unpriced {
                                            p.warn
                                        } else {
                                            p.text_secondary
                                        }));
                                });
                            }

                            ui.row().min_w(140.0).justify_end().show(|ui| {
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
                                .show(|ui| {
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

                            ui.row().w(14.0).justify_end().show(|ui| {
                                ui.icon(IconName::ChevronRight)
                                    .size(14.0)
                                    .text_color(c(p.text_tertiary()));
                            });
                        });
                    });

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
                        .show(|ui| {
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
