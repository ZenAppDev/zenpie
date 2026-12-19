use cpui::{Key, Ui};
use cpui_icons::IconName;
use zenpie_api::PeerHealth;

use super::ShellView;
use super::components::{
    c, c_alpha, dot, floating_page_drawer_sized, hairline_h, label, mask_account, metric_text,
    mono_text, padded_page, page_header_bar, pointer_on_hover, scroll_column, state_layer_hover,
    status_color, tonal_section, weight,
};
use crate::federation::{TraceRow, zone_label};
use crate::pages::Status;
use crate::session::{Command, LiveAgentRow};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::type_scale;
use crate::ui::motion::entrance;

#[derive(Debug, Default, PartialEq, Eq)]
struct TodaySummary {
    requests: usize,
    succeeded: usize,
    input_tokens: u64,
    output_tokens: u64,
}

impl TodaySummary {
    fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

fn summarize_today_traces(traces: &[TraceRow], now_ms: u64) -> TodaySummary {
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;
    let cutoff = now_ms.saturating_sub(DAY_MS);
    let mut out = TodaySummary::default();
    for tr in traces {
        if super::usage::trace_drawer::is_mcp_noise_trace(tr) {
            continue;
        }
        if tr.started_at_ms >= cutoff {
            out.requests += 1;
            if (200..400).contains(&tr.status) {
                out.succeeded += 1;
            }
            out.input_tokens = out
                .input_tokens
                .saturating_add(tr.input_tokens.unwrap_or(0));
            out.output_tokens = out
                .output_tokens
                .saturating_add(tr.output_tokens.unwrap_or(0));
        }
    }
    out
}

use super::usage::{
    ReasoningBadgeTone, format_duration_ms, format_row_reasoning_badge, format_token_count,
    normalized_trace_input_tokens, trace_cache_hit_pct, trace_output_tps,
};
use desktop_widgets::ui::usage::mismatch::trace_model_mismatch;
use desktop_widgets::ui::usage::requests::trace_status_kind;

fn format_trace_ago(started_at_ms: u64, now_ms: u64) -> String {
    let diff_secs = now_ms.saturating_sub(started_at_ms) / 1000;
    if diff_secs < 60 {
        "刚刚".into()
    } else if diff_secs < 3600 {
        format!("{} 分钟前", diff_secs / 60)
    } else if diff_secs < 86_400 {
        format!("{} 小时前", diff_secs / 3600)
    } else {
        format!("{} 天前", diff_secs / 86_400)
    }
}

fn friendly_agent_name(raw: &str) -> String {
    let resolved = crate::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        "直接调用".into()
    } else {
        resolved
    }
}

fn count_detected_agents(agent_rows: &[LiveAgentRow]) -> (usize, usize) {
    let detected_active = agent_rows.iter().filter(|r| r.active && r.detected).count();
    let synced_detected = agent_rows
        .iter()
        .filter(|r| {
            r.active
                && r.detected
                && (r.last_snapshot.is_some()
                    || r.private_state.has_managed_rules
                    || !r.private_state.managed_skill_names.is_empty())
        })
        .count();
    (detected_active, synced_detected)
}

impl ShellView {
    pub(super) fn live_overview(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let reduce_motion = self.reduce_motion();
        let mcp_enabled = self.is_mcp_enabled();
        let is_remote = self.is_remote_workspace();
        let gateway_copied = self.gateway_copied;
        let (endpoint_url, gw_status) = self.gateway_endpoint_and_status();
        let active_conn = self
            .live
            .as_ref()
            .map_or(crate::session::InstanceConnectionState::Running, |l| {
                l.active_connection()
            });
        let gw_online = active_conn.is_online();

        let has_selected = self
            .live
            .as_ref()
            .and_then(|l| l.selected_trace_id.as_ref())
            .is_some();
        if has_selected && !self.palette_open && !self.remote_sheet_open && ui.take_key(Key::Escape)
        {
            self.select_trace(None);
        }

        let (Some(live), flow_canvas) = (self.live.as_ref(), &mut self.flow_canvas_state) else {
            return;
        };

        let now_ms = zenpie_x::now_unix_ms();
        let today = summarize_today_traces(&live.traces, now_ms);

        let service_status_label = active_conn.label();

        let visible_traces: Vec<&TraceRow> = live
            .traces
            .iter()
            .filter(|tr| !super::usage::trace_drawer::is_mcp_noise_trace(tr))
            .collect();

        let req_sub = match (today.succeeded * 100).checked_div(today.requests) {
            Some(rate) => format!("近 24 小时 · 成功率 {rate}%"),
            None if visible_traces.is_empty() => "等待首次请求".to_string(),
            None => format!("历史共 {} 条记录", visible_traces.len()),
        };

        let tok_sub = if today.total_tokens() == 0 {
            "近 24 小时暂无消耗".to_string()
        } else {
            format!(
                "输入 {} · 输出 {}",
                format_token_count(today.input_tokens),
                format_token_count(today.output_tokens)
            )
        };

        let (connected_agents, synced_agents) = count_detected_agents(&live.agent_rows);
        let agent_sub = if connected_agents == 0 {
            "点击前往接入 AI 工具".to_string()
        } else if synced_agents > 0 {
            format!("已同步 {synced_agents} 个配置")
        } else {
            "点击一键同步配置".to_string()
        };

        let active_model_count = if !live.detailed_models.is_empty() {
            live.detailed_models.len()
        } else {
            live.provider_models
                .providers
                .iter()
                .flat_map(|pr| pr.models.iter())
                .filter(|m| m.enabled)
                .count()
        };
        let configured_providers = live
            .keypools
            .iter()
            .filter(|kp| kp.keys.iter().any(|k| k.health == "healthy"))
            .count();
        let model_sub = match &live.overview {
            Some(ov) if ov.key_count > 0 => format!(
                "{} / {} 个密钥正常 · {} 个模型源",
                ov.healthy_keys, ov.key_count, ov.pool_count
            ),
            Some(ov) if ov.pool_count > 0 => format!("已接入 {} 个模型源", ov.pool_count),
            _ if active_model_count == 0 => "添加模型源即可使用".to_string(),
            _ if configured_providers > 0 => format!("来自 {configured_providers} 个可用模型源"),
            _ => "已启用可用模型".to_string(),
        };

        let metric_cells = [
            (
                "ov-metric-requests",
                "今日请求",
                today.requests.to_string(),
                req_sub,
                PageId::Requests,
            ),
            (
                "ov-metric-tokens",
                "今日 Token",
                format_token_count(today.total_tokens()),
                tok_sub,
                PageId::Usage,
            ),
            (
                "ov-metric-agents",
                "已连 AI 工具",
                connected_agents.to_string(),
                agent_sub,
                PageId::Agents,
            ),
            (
                "ov-metric-models",
                "活跃模型",
                active_model_count.to_string(),
                model_sub,
                PageId::Providers,
            ),
        ];

        let hover_bg = state_layer_hover(&p, false);
        let copy_bg = if gateway_copied {
            c(p.primary_container())
        } else {
            c(p.surface_container_high())
        };
        let status_fg = if gateway_copied {
            p.on_primary_container()
        } else {
            p.text_primary
        };
        let endpoint_fg = if gateway_copied {
            p.on_primary_container()
        } else {
            p.text_secondary
        };
        let copy_hover_bg = state_layer_hover(&p, gateway_copied);

        let selected_id = live.selected_trace_id.as_deref();
        let selected_trace =
            selected_id.and_then(|id| visible_traces.iter().copied().find(|t| t.request_id == id));
        let (selected_context_window, selected_supports_reasoning) =
            crate::ui::usage::trace_model_window_and_reasoning(
                selected_trace,
                &live.detailed_models,
            );
        let detail_snapshot = live.usage.detail.as_ref();
        let detail_loading = live.usage.detail_loading;
        let mut card_state = selected_trace
            .is_some()
            .then(|| live.usage.context_card.clone());
        let mut card_state_updated = false;
        let mut fetch_preview: Option<(String, Option<String>, Option<String>)> = None;

        let mut nav_target: Option<PageId> = None;
        let mut next_selected: Option<Option<String>> = None;
        let mut copy_req_id: Option<String> = None;
        let mut copy_endpoint = false;
        let mut probe_peer_id: Option<String> = None;

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar(ui, &p, "总览", None, |ui| {
                let (_, copy_resp) = ui
                    .row()
                    .h(34.0)
                    .px(14.0)
                    .rounded_full()
                    .bg(copy_bg)
                    .hover(|s| s.bg(copy_hover_bg))
                    .items_center()
                    .gap(8.0)
                    .children_with_response(|ui| {
                        dot(ui, &p, gw_status);
                        label(ui, type_scale::SUB, status_fg, service_status_label)
                            .font_weight(weight(500));
                        mono_text(ui, endpoint_fg, &endpoint_url).truncate();
                        ui.icon(if gateway_copied {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .size(13.0)
                        .text_color(c(endpoint_fg));
                    });
                ui.tooltip(
                    &copy_resp,
                    if gateway_copied {
                        "已复制接入地址"
                    } else {
                        "复制接入地址"
                    },
                );
                pointer_on_hover(ui, &copy_resp);
                if copy_resp.clicked() {
                    copy_endpoint = true;
                }
            });

            scroll_column(ui).gap(16.0).children(|ui| {

                tonal_section(ui, &p).children(|ui| {
                    ui.grid_cols(4).w_fill().items_stretch().children(|ui| {
                        for (idx, (key, title, value, sub, target)) in
                            metric_cells.into_iter().enumerate()
                        {
                            ui.row().w_fill().h_fill().items_stretch().children(|ui| {
                                if idx > 0 {
                                    ui.column()
                                        .w(1.0)
                                        .h_fill()
                                        .my(14.0)
                                        .bg(c(p.outline_variant()));
                                }
                                ui.key(key, |ui| {
                                    let cell_clickable = !(is_remote && target.is_local_only());
                                    let (_, resp) = ui
                                        .column()
                                        .w_fill()
                                        .px(20.0)
                                        .py(16.0)
                                        .gap(6.0)
                                        .when(cell_clickable, |col| col.hover(|s| s.bg(hover_bg)))
                                        .children_with_response(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .h(20.0)
                                                .items_center()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        title,
                                                    )
                                                    .truncate();
                                                });
                                            ui.row()
                                                .w_fill()
                                                .h(32.0)
                                                .items_baseline()
                                                .children(|ui| {
                                                    metric_text(ui, p.text_primary, value)
                                                        .truncate();
                                                });
                                            ui.row()
                                                .w_fill()
                                                .h(20.0)
                                                .items_center()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_tertiary(),
                                                        sub,
                                                    )
                                                    .tabular_nums(true)
                                                    .w_fill()
                                                    .truncate();
                                                });
                                        });
                                    if cell_clickable {
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() {
                                            nav_target = Some(target);
                                        }
                                    }
                                });
                            });
                        }
                    });
                });


                if let Some(ticker_req) =
                    flow_canvas.render(ui, p, reduce_motion, live, gw_online)
                {
                    next_selected = Some(Some(ticker_req));
                }


                tonal_section(ui, &p).children(|ui| {
                    ui.row()
                        .w_fill()
                        .px(20.0)
                        .py(16.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "最近请求速览");
                            if ui.button("查看全部请求记录").ghost().clicked() {
                                nav_target = Some(PageId::Requests);
                            }
                        });

                    if visible_traces.is_empty() {
                        hairline_h(ui, &p);
                        ui.column()
                            .w_fill()
                            .px(20.0)
                            .py(28.0)
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, "还没有请求记录");
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "通过任意 AI 工具发起对话后，最近的模型请求和耗时都会显示在这里。",
                                );
                            });
                    } else {
                        ui.column().w_fill().p(10.0).gap(6.0).children(|ui| {
                            for (idx, tr) in
                                visible_traces.iter().copied().take(6).enumerate()
                            {
                                let row_status = trace_status_kind(tr);
                                let model_mismatch = trace_model_mismatch(tr);
                                let model_display = tr
                                    .actual_model
                                    .as_deref()
                                    .filter(|s| {
                                        let trimmed = s.trim();
                                        !trimmed.is_empty()
                                            && !(tr.kind == "mcp" && trimmed.starts_with("tool:"))
                                    })
                                    .unwrap_or(&tr.target);
                                let agent_display = friendly_agent_name(&tr.agent);
                                let mut meta_parts = vec![agent_display];
                                let provider_display = if tr.provider.trim().is_empty()
                                    || tr.provider.trim() == "—"
                                {
                                    String::new()
                                } else {
                                    mask_account(&tr.provider, hide_accounts)
                                };
                                if !provider_display.is_empty() {
                                    meta_parts.push(provider_display);
                                }
                                if let Some(proto) =
                                    super::usage::trace_drawer::format_trace_protocol(tr)
                                    && (tr.translated || proto.contains('→'))
                                {
                                    meta_parts.push(proto);
                                }
                                meta_parts.push(format_trace_ago(tr.started_at_ms, now_ms));

                                let has_tokens =
                                    tr.input_tokens.is_some() || tr.output_tokens.is_some();
                                let input_tok = normalized_trace_input_tokens(tr);
                                let output_tok = tr.output_tokens.unwrap_or(0);
                                let reasoning_tok = tr.reasoning_tokens.filter(|&v| v > 0);
                                let cache_read = tr.cache_read_tokens.filter(|&v| v > 0);
                                let cache_hit = trace_cache_hit_pct(tr);
                                let speed = trace_output_tps(tr);
                                let reasoning_badge = format_row_reasoning_badge(tr);
                                let thinking_elapsed = (reasoning_tok.is_some()
                                    || tr.reasoning_observed)
                                    .then_some(tr.ttft_ms)
                                    .flatten();

                                let mut token_parts: Vec<(String, u32)> = Vec::new();
                                if has_tokens {
                                    token_parts.push((
                                        format!("输入 {}", format_token_count(input_tok)),
                                        p.info,
                                    ));
                                    if let Some(read) = cache_read {
                                        let pct_suffix = cache_hit
                                            .map(|pct| format!(" · {pct}%"))
                                            .unwrap_or_default();
                                        token_parts.push((
                                            format!(
                                                "缓存 {}{}",
                                                format_token_count(read),
                                                pct_suffix
                                            ),
                                            p.ok,
                                        ));
                                    }
                                    if let Some(reason) = reasoning_tok {
                                        token_parts.push((
                                            format!("思考 {}", format_token_count(reason)),
                                            p.accent_text(),
                                        ));
                                    } else if tr.reasoning_observed {
                                        token_parts.push(("思考 已触发".into(), p.accent_text()));
                                    }
                                    token_parts.push((
                                        format!("输出 {}", format_token_count(output_tok)),
                                        p.text_secondary,
                                    ));
                                }

                                let mut timing_parts: Vec<String> = Vec::new();
                                if let Some(ms) = thinking_elapsed {
                                    timing_parts.push(format!("思考 {}", format_duration_ms(ms)));
                                } else if let Some(ms) = tr.ttft_ms {
                                    timing_parts.push(format!("首字 {}", format_duration_ms(ms)));
                                }
                                timing_parts
                                    .push(format!("总耗时 {}", format_duration_ms(tr.total_ms)));
                                if let Some(speed) = speed {
                                    timing_parts.push(format!("{speed:.1} tok/s"));
                                }

                                let selected = selected_id == Some(tr.request_id.as_str());
                                let row_hover_bg = state_layer_hover(&p, selected);
                                let primary_fg = if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                };
                                let secondary_fg = if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_secondary
                                };
                                let tile_bg = if selected {
                                    c_alpha(
                                        p.primary_container(),
                                        if p.is_dark() { 0.55 } else { 0.62 },
                                    )
                                } else {
                                    c_alpha(p.surface_container, if p.is_dark() { 0.72 } else { 0.86 })
                                };

                                ui.key(("ov-trace", idx, &tr.request_id), |ui| {
                                    let (_, resp) = ui
                                        .column()
                                        .w_fill()
                                        .min_w(0.0)
                                        .px(14.0)
                                        .py(10.0)
                                        .gap(6.0)
                                        .rounded(10.0)
                                        .bg(tile_bg)
                                        .hover(|s| s.bg(row_hover_bg))
                                        .children_with_response(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .items_center()
                                                .justify_between()
                                                .gap(12.0)
                                                .children(|ui| {
                                                    ui.row()
                                                        .min_w(0.0)
                                                        .items_center()
                                                        .gap(8.0)
                                                        .children(|ui| {
                                                            dot(ui, &p, row_status);
                                                            label(
                                                                ui,
                                                                type_scale::BODY,
                                                                primary_fg,
                                                                model_display,
                                                            )
                                                            .font_weight(weight(560))
                                                            .truncate();
                                                            if model_mismatch.is_some() {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    p.warn,
                                                                    "（与请求不一致）",
                                                                )
                                                                .font_weight(weight(500));
                                                            }
                                                            if let Some((badge, tone)) =
                                                                &reasoning_badge
                                                            {
                                                                let (badge_fg, badge_bg) = match tone
                                                                {
                                                                    ReasoningBadgeTone::Accent => (
                                                                        p.accent_text(),
                                                                        p.accent_text(),
                                                                    ),
                                                                    ReasoningBadgeTone::Warn => {
                                                                        (p.warn, p.warn)
                                                                    }
                                                                    ReasoningBadgeTone::Muted => (
                                                                        p.text_secondary,
                                                                        p.text_secondary,
                                                                    ),
                                                                };
                                                                ui.row()
                                                                    .px(6.0)
                                                                    .py(1.0)
                                                                    .rounded(5.0)
                                                                    .bg(c_alpha(
                                                                        badge_bg,
                                                                        if p.is_dark() {
                                                                            0.18
                                                                        } else {
                                                                            0.10
                                                                        },
                                                                    ))
                                                                    .children(|ui| {
                                                                        label(
                                                                            ui,
                                                                            type_scale::CAPTION,
                                                                            badge_fg,
                                                                            badge,
                                                                        );
                                                                    });
                                                            }
                                                        });
                                                    ui.row()
                                                        .items_center()
                                                        .gap(10.0)
                                                        .children(|ui| {
                                                            if tr.status == 499 {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    status_color(&p, row_status),
                                                                    "已取消",
                                                                )
                                                                .font_weight(weight(500));
                                                            } else {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    status_color(&p, row_status),
                                                                    tr.status,
                                                                )
                                                                .mono()
                                                                .font_weight(weight(500))
                                                                .tabular_nums(true);
                                                            }
                                                            ui.icon(IconName::ChevronRight)
                                                                .size(14.0)
                                                                .text_color(c(p.text_tertiary()));
                                                        });
                                                });

                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .flex_wrap()
                                                .items_center()
                                                .gap(6.0)
                                                .children(|ui| {
                                                    for (i, part) in
                                                        meta_parts.iter().enumerate()
                                                    {
                                                        if i > 0 {
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                p.text_tertiary(),
                                                                "·",
                                                            );
                                                        }
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            secondary_fg,
                                                            part,
                                                        )
                                                        .tabular_nums(true);
                                                    }
                                                });

                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap_x(14.0)
                                                .gap_y(4.0)
                                                .children(|ui| {
                                                    ui.row()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap(6.0)
                                                        .children(|ui| {
                                                            if token_parts.is_empty() {
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.text_tertiary(),
                                                                    "Token 未上报",
                                                                );
                                                            } else {
                                                                for (text, color) in
                                                                    &token_parts
                                                                {
                                                                    ui.row()
                                                                        .px(7.0)
                                                                        .py(2.0)
                                                                        .rounded(6.0)
                                                                        .bg(c_alpha(
                                                                            *color,
                                                                            if p.is_dark() {
                                                                                0.16
                                                                            } else {
                                                                                0.09
                                                                            },
                                                                        ))
                                                                        .children(|ui| {
                                                                            label(
                                                                                ui,
                                                                                type_scale::CAPTION,
                                                                                *color,
                                                                                text,
                                                                            )
                                                                            .tabular_nums(true);
                                                                        });
                                                                }
                                                            }
                                                        });
                                                    ui.row()
                                                        .items_center()
                                                        .gap(6.0)
                                                        .children(|ui| {
                                                            for (i, part) in
                                                                timing_parts.iter().enumerate()
                                                            {
                                                                if i > 0 {
                                                                    label(
                                                                        ui,
                                                                        type_scale::CAPTION,
                                                                        p.text_tertiary(),
                                                                        "·",
                                                                    );
                                                                }
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    secondary_fg,
                                                                    part,
                                                                )
                                                                .mono()
                                                                .tabular_nums(true);
                                                            }
                                                        });
                                                });
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        next_selected = Some(Some(tr.request_id.clone()));
                                    }
                                });
                            }
                        });
                    }
                });

                if !live.peers.is_empty() {
                    tonal_section(ui, &p).children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(20.0)
                            .py(16.0)
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("多设备连接（{} 台）", live.peers.len()),
                                );
                                if ui
                                    .button("管理设备")
                                    .ghost()
                                    .disabled(is_remote)
                                    .tooltip(if is_remote {
                                        "仅限本地实例"
                                    } else {
                                        "前往远程服务器设置"
                                    })
                                    .clicked()
                                {
                                    nav_target =
                                        Some(PageId::Settings(SettingsSection::RemoteServers));
                                }
                            });

                        for peer in &live.peers {
                            let peer_status = match peer.health {
                                PeerHealth::Online => Status::Ok,
                                PeerHealth::Degraded => Status::Warn,
                                PeerHealth::Probing => Status::Idle,
                                PeerHealth::Unreachable | _ => Status::Error,
                            };
                            let health_str = match peer.health {
                                PeerHealth::Online => "在线",
                                PeerHealth::Degraded => "响应较慢",
                                PeerHealth::Probing => "探测中…",
                                PeerHealth::Unreachable | _ => "离线",
                            };
                            let latency_part = peer
                                .latency_ms
                                .map(|ms| format!(" · {ms} ms"))
                                .unwrap_or_default();
                            let peer_name = if peer.name.trim().is_empty() {
                                mask_account(&peer.id, hide_accounts)
                            } else {
                                mask_account(&peer.name, hide_accounts)
                            };
                            let mut meta = format!(
                                "{health_str} · {}{latency_part} · {} 个模型",
                                zone_label(peer.zone),
                                peer.model_count
                            );
                            if mcp_enabled && peer.mcp_tool_count > 0 {
                                meta.push_str(&format!(" · {} 个工具", peer.mcp_tool_count));
                            }

                            hairline_h(ui, &p);
                            ui.key(("ov-peer", &peer.id), |ui| {
                                ui.row()
                                    .w_fill()
                                    .h(52.0)
                                    .px(20.0)
                                    .items_center()
                                    .justify_between()
                                    .gap(16.0)
                                    .children(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .gap(12.0)
                                            .children(|ui| {
                                                dot(ui, &p, peer_status);
                                                ui.column()
                                                    .w_fill()
                                                    .gap(1.0)
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::BODY,
                                                            p.text_primary,
                                                            &peer_name,
                                                        )
                                                        .font_weight(weight(500))
                                                        .w_fill()
                                                        .truncate();
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_secondary,
                                                            &meta,
                                                        )
                                                        .tabular_nums(true)
                                                        .w_fill()
                                                        .truncate();
                                                    });
                                            });
                                        if ui.button("检测连接").outline().clicked() {
                                            probe_peer_id = Some(peer.id.clone());
                                        }
                                    });
                            });
                        }
                    });
                }
            });
            });


            if let (Some(trace), Some(drawer_card_state)) = (selected_trace, card_state.as_mut()) {
                let progress = entrance(ui, "overview-trace-drawer", reduce_motion, 0.18);
                let drawer = floating_page_drawer_sized(ui, &p, 580.0, progress, |ui| {
                    super::usage::trace_drawer::render_trace_drawer(
                        ui,
                        &p,
                        trace,
                        hide_accounts,
                        Some(super::usage::trace_drawer::TraceDrawerContext {
                            detail: detail_snapshot,
                            detail_loading,
                            context_window: selected_context_window,
                            supports_reasoning: selected_supports_reasoning,
                            card_state: drawer_card_state,
                        }),
                    )
                });
                card_state_updated = true;
                if drawer.inner.close_clicked || drawer.outside_clicked {
                    next_selected = Some(None);
                }
                if let Some(id) = drawer.inner.copy_request_id {
                    copy_req_id = Some(id);
                }
                if let Some(req) = drawer.inner.fetch_preview {
                    fetch_preview = Some(req);
                }
            }
        });

        if card_state_updated
            && let Some(next_card_state) = card_state
            && let Some(live) = &mut self.live
        {
            live.usage.context_card = next_card_state;
        }
        if let Some((request_id, kind, item_name)) = fetch_preview
            && let Some(live) = &mut self.live
        {
            live.usage.context_card.preview =
                super::usage::context_card::ContextPreviewState::Loading;
            let _ = live.tx.send(Command::LoadTracePreview {
                request_id,
                kind,
                item_name,
            });
        }

        if copy_endpoint {
            self.copy_gateway_endpoint(ui);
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
        if let Some(target) = nav_target {
            self.goto(target);
        }
        if let Some(pid) = probe_peer_id
            && let Some(live) = &mut self.live
        {
            live.probing_servers.insert(pid.clone());
            let _ = live.tx.send(Command::ProbePeer { id: pid });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::ThemeMode;
    use crate::ui::state::LiveMatrix;

    #[core::prelude::v1::test]
    fn today_summary_counts_only_recent_24h_traces() {
        let now_ms = 1_750_000_000_000u64;
        let recent = TraceRow {
            request_id: "r1".into(),
            started_at_ms: now_ms - 3_600_000,
            status: 200,
            input_tokens: Some(1200),
            output_tokens: Some(300),
            ..TraceRow::default()
        };
        let old = TraceRow {
            request_id: "r2".into(),
            started_at_ms: now_ms - 48 * 3_600_000,
            status: 500,
            input_tokens: Some(9000),
            output_tokens: Some(1000),
            ..TraceRow::default()
        };
        let sum = summarize_today_traces(&[recent, old], now_ms);
        assert_eq!(sum.requests, 1);
        assert_eq!(sum.succeeded, 1);
        assert_eq!(sum.total_tokens(), 1500);
        assert_eq!(format_token_count(sum.total_tokens()), "1.5K");
    }

    #[core::prelude::v1::test]
    fn count_detected_agents_ignores_undetected_and_disabled_plugins() {
        use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};

        let make = |id: &str, active: bool, detected: bool, synced: bool| LiveAgentRow {
            plugin_id: id.into(),
            name: id.into(),
            version: "1.0.2".into(),
            active,
            detected,
            binary_path: detected.then(|| format!("/bin/{id}")),
            last_snapshot: synced.then(|| "snap-1".into()),
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy::default(),
            launch_status: None,
        };

        let rows = vec![
            make("agent-pi", true, true, true),
            make("agent-zed", true, true, false),
            make("agent-claude", true, false, true),
            make("agent-codex", true, false, false),
            make("agent-opencode", false, true, true),
        ];
        assert_eq!(count_detected_agents(&rows), (2, 1));
    }

    #[core::prelude::v1::test]
    fn live_overview_renders_metrics_traces_and_peers_offscreen() {
        let (mut live, _rx) = LiveMatrix::new_for_test();
        let now_ms = zenpie_x::now_unix_secs().saturating_mul(1_000);
        live.traces = vec![
            TraceRow {
                request_id: "ov_req_1".into(),
                started_at_ms: now_ms.saturating_sub(60_000),
                kind: "inference".into(),
                agent: "claude".into(),
                target: "claude-sonnet-4".into(),
                provider: "zenmux".into(),
                status: 200,
                total_ms: 842,
                input_tokens: Some(1_200),
                output_tokens: Some(300),
                ..TraceRow::default()
            },
            TraceRow {
                request_id: "ov_req_2".into(),
                started_at_ms: now_ms.saturating_sub(180_000),
                kind: "inference".into(),
                agent: "codex".into(),
                target: "gpt-5".into(),
                provider: "openai".into(),
                status: 429,
                total_ms: 140,
                ..TraceRow::default()
            },
        ];

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let mut shell = ShellView::new(PageId::Overview, mode, false).with_preview_live();
            if let Some(l) = shell.live.as_mut() {
                l.traces = live.traces.clone();
            }
            let mut target = cpui::Offscreen::new(1120.0, 720.0, 1.0).expect("offscreen");
            let theme = if mode == ThemeMode::Dark {
                cpui::Theme::dark()
            } else {
                cpui::Theme::light()
            };
            let mut ctx = cpui::Context::new(theme);
            ctx.frame(&mut target, &mut shell);
            let normal_pixels = target.snapshot().pixels.clone();
            assert!(!normal_pixels.is_empty());

            shell.gateway_copied = true;
            ctx.frame(&mut target, &mut shell);
            let copied_pixels = target.snapshot().pixels.clone();
            assert_ne!(
                normal_pixels, copied_pixels,
                "copied state should visibly highlight the header endpoint pill"
            );

            shell.gateway_copied = false;
            shell.select_trace(Some("ov_req_1".into()));
            ctx.frame(&mut target, &mut shell);
            let drawer_pixels = target.snapshot().pixels.clone();
            assert_eq!(shell.page, PageId::Overview);
            assert_ne!(
                normal_pixels, drawer_pixels,
                "selecting a trace on overview should open the inline detail drawer"
            );
        }
    }
}
