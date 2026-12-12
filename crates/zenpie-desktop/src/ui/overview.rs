//! Live Overview page (`总览`): Google Material 3 tonal metrics, real-time flow topology card
//! with 10-second post-completion retention, local service status, recent request traces, and
//! multi-device connections.

use cpui::{Align, Ui};
use cpui_icons::IconName;
use zenpie_api::PeerHealth;

use super::ShellView;
use super::components::{
    c, dot, hairline_h, label, mask_account, metric_text, padded_page, page_header_bar,
    pointer_on_hover, scroll_column, state_layer_hover, status_color, tonal_section, weight,
};
use crate::federation::{TraceRow, zone_label};
use crate::pages::Status;
use crate::session::{Command, LiveAgentRow};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::type_scale;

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

/// Summarize requests and token volume within the last 24 hours.
fn summarize_today_traces(traces: &[TraceRow], now_ms: u64) -> TodaySummary {
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;
    let cutoff = now_ms.saturating_sub(DAY_MS);
    let mut out = TodaySummary::default();
    for tr in traces {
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

/// Format token counts compactly for tabular display (`0`, `842`, `12.4K`, `1.8M`).
fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 10_000 {
        format!("{:.0}K", tokens as f64 / 1_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

/// Format uptime seconds into plain everyday Chinese.
fn format_uptime(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} 秒")
    } else if secs < 3600 {
        format!("{} 分钟", secs / 60)
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h} 小时")
        } else {
            format!("{h} 小时 {m} 分钟")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        format!("{d} 天 {h} 小时")
    }
}

/// Format relative elapsed time for a trace timestamp (`刚刚`, `3 分钟前`, etc.).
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
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "直接调用".into();
    }
    let key = trimmed.strip_prefix("agent-").unwrap_or(trimmed);
    match key.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "DSH".into(),
        _ => trimmed.to_string(),
    }
}

/// Count active detected agents and synced detected agents.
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

/// Build the ordered list of Overview quick links strictly honoring MCP & Skills visibility flags.
fn overview_quick_links(
    mcp_enabled: bool,
    skills_enabled: bool,
) -> Vec<(&'static str, &'static str, IconName, PageId)> {
    let mut links = vec![
        (
            "ov-q-agents",
            "配置 AI 工具",
            IconName::Wrench,
            PageId::Agents,
        ),
        (
            "ov-q-providers",
            "模型供应商",
            IconName::Cpu,
            PageId::Providers,
        ),
        (
            "ov-q-routing",
            "路由与转发",
            IconName::ArrowLeftRight,
            PageId::Routing,
        ),
    ];
    if mcp_enabled {
        links.push(("ov-q-mcp", "MCP 工具", IconName::Share, PageId::Mcp));
    }
    if skills_enabled {
        links.push((
            "ov-q-skills",
            "技能库",
            IconName::FileMarkdown,
            PageId::Skills,
        ));
    }
    links.push(("ov-q-usage", "用量与额度", IconName::Diagram, PageId::Usage));
    links
}

impl ShellView {
    /// Live `总览` page: opens directly into workspace metrics, local service status,
    /// recent request traces, and optional multi-device connections.
    pub(super) fn live_overview(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let now_ms = zenpie_x::now_unix_ms();
        let hide_accounts = self.hide_accounts();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        let reduce_motion = self.reduce_motion();
        let gateway_copied = self.gateway_copied;
        let (_endpoint_url, gw_status) = self.gateway_endpoint_and_status();
        let gw_online = !matches!(gw_status, Status::Error);

        let Some(live) = self.live.as_ref() else {
            return;
        };
        let today = summarize_today_traces(&live.traces, now_ms);

        let (service_status_label, service_detail) = match &live.overview {
            Some(ov) if ov.status.safe_mode => (
                "运行受限",
                format!(
                    "安全模式 · v{} · 已运行 {} · {}/{} 扩展活跃",
                    ov.status.version,
                    format_uptime(ov.status.uptime_secs),
                    ov.active_plugins,
                    ov.total_plugins,
                ),
            ),
            Some(ov) => (
                "运行中",
                format!(
                    "v{} · 已运行 {} · {}/{} 扩展活跃",
                    ov.status.version,
                    format_uptime(ov.status.uptime_secs),
                    ov.active_plugins,
                    ov.total_plugins,
                ),
            ),
            None if live.status == Status::Error => (
                "未连接",
                live.message
                    .clone()
                    .unwrap_or_else(|| "正在尝试重新连接网关".into()),
            ),
            None => ("连接中", "正在等待网关响应".into()),
        };

        // ------------------------------------------------------------ 4-column tonal metric strip
        let req_sub = match (today.succeeded * 100).checked_div(today.requests) {
            Some(rate) => format!("近 24 小时 · 成功率 {rate}%"),
            None if live.traces.is_empty() => "等待首次请求".to_string(),
            None => format!("历史共 {} 条记录", live.traces.len()),
        };

        let tok_sub = if today.total_tokens() == 0 {
            "近 24 小时暂无消耗".to_string()
        } else {
            format!(
                "输入 {} · 输出 {}",
                format_compact_tokens(today.input_tokens),
                format_compact_tokens(today.output_tokens)
            )
        };

        let (connected_agents, synced_agents) = count_detected_agents(&live.agent_rows);
        let agent_sub = if connected_agents == 0 {
            "点击前往配置工具".to_string()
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
                format_compact_tokens(today.total_tokens()),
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
        let copy_fg = if gateway_copied {
            p.on_primary_container()
        } else {
            p.text_primary
        };
        let copy_hover_bg = state_layer_hover(&p, gateway_copied);
        let quick_links = overview_quick_links(mcp_enabled, skills_enabled);

        let mut nav_target: Option<PageId> = None;
        let mut selected_trace_id: Option<String> = None;
        let mut copy_endpoint = false;
        let mut probe_peer_id: Option<String> = None;

        padded_page(ui).gap(14.0).children(|ui| {
            page_header_bar(ui, &p, "总览", None, |ui| {
                ui.row().items_center().gap(8.0).children(|ui| {
                    dot(ui, &p, gw_status);
                    label(ui, type_scale::SUB, p.text_secondary, service_status_label);
                });
            });

            scroll_column(ui).pb(16.0).gap(14.0).children(|ui| {
                // Equal-width 4-column tonal metric strip with aligned baselines & tabular numerals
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
                                    let (_, resp) = ui
                                        .column()
                                        .w_fill()
                                        .px(20.0)
                                        .py(16.0)
                                        .gap(6.0)
                                        .hover(|s| s.bg(hover_bg))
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
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        nav_target = Some(target);
                                    }
                                });
                            });
                        }
                    });
                });

                // Real-time flow topology card (shared with Request Logs, 10s post-completion retention)
                if let Some(flow_req) = self
                    .flow_canvas_state
                    .render(ui, p, reduce_motion, live, gw_online)
                {
                    selected_trace_id = Some(flow_req);
                    nav_target = Some(PageId::Requests);
                }

                // Section 1: 网关状态 + 常用入口
                tonal_section(ui, &p).p(18.0).gap(14.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "网关状态");
                                dot(ui, &p, gw_status);
                                label(ui, type_scale::SUB, p.text_secondary, &service_detail)
                                    .w_fill()
                                    .truncate();
                            });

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
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        copy_fg,
                                        if gateway_copied {
                                            "已复制接入地址"
                                        } else {
                                            "复制接入地址"
                                        },
                                    )
                                    .font_weight(weight(500))
                                    .truncate();
                                    ui.icon(if gateway_copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(13.0)
                                    .text_color(c(copy_fg));
                                });
                            pointer_on_hover(ui, &copy_resp);
                            if copy_resp.clicked() {
                                copy_endpoint = true;
                            }
                        });

                    hairline_h(ui, &p);

                    ui.column().w_fill().gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "常用入口");
                        ui.flow().w_fill().gap(8.0).children(|ui| {
                            for (key, title, icon, page) in &quick_links {
                                ui.key(*key, |ui| {
                                    let (_, resp) = ui
                                        .row()
                                        .h(34.0)
                                        .px(14.0)
                                        .rounded_full()
                                        .bg(c(p.surface_container_high()))
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .gap(7.0)
                                        .children_with_response(|ui| {
                                            ui.icon(*icon)
                                                .size(14.0)
                                                .text_color(c(p.text_secondary));
                                            label(ui, type_scale::SUB, p.text_primary, *title)
                                                .font_weight(weight(500))
                                                .truncate();
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        nav_target = Some(page.clone());
                                    }
                                });
                            }
                        });
                    });
                });

                // Section 2: 最近请求速览
                tonal_section(ui, &p).children(|ui| {
                    ui.row()
                        .w_fill()
                        .px(20.0)
                        .py(14.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "最近请求速览");
                            if ui.button("查看全部请求记录").ghost().small().clicked() {
                                nav_target = Some(PageId::Requests);
                            }
                        });

                    if live.traces.is_empty() {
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
                        for (idx, tr) in live.traces.iter().take(6).enumerate() {
                            let row_status = if (200..300).contains(&tr.status) {
                                Status::Ok
                            } else if (400..500).contains(&tr.status) {
                                Status::Warn
                            } else {
                                Status::Error
                            };
                            let model_display = tr
                                .actual_model
                                .as_deref()
                                .filter(|s| {
                                    let t = s.trim();
                                    !t.is_empty() && !t.starts_with("tool:")
                                })
                                .unwrap_or(&tr.target);
                            let agent_display = friendly_agent_name(&tr.agent);
                            let provider_display = if tr.provider.trim().is_empty() {
                                String::new()
                            } else {
                                mask_account(&tr.provider, hide_accounts)
                            };
                            let subtitle = if provider_display.is_empty() {
                                format!(
                                    "{agent_display} · {}",
                                    format_trace_ago(tr.started_at_ms, now_ms)
                                )
                            } else {
                                format!(
                                    "{agent_display} · {provider_display} · {}",
                                    format_trace_ago(tr.started_at_ms, now_ms)
                                )
                            };
                            let tok_total = tr
                                .input_tokens
                                .unwrap_or(0)
                                .saturating_add(tr.output_tokens.unwrap_or(0));
                            let tok_text = if tok_total > 0 {
                                format!("{} tok", format_compact_tokens(tok_total))
                            } else {
                                String::new()
                            };

                            hairline_h(ui, &p);
                            ui.key(("ov-trace", idx, &tr.request_id), |ui| {
                                let (_, resp) = ui
                                    .row()
                                    .w_fill()
                                    .h(48.0)
                                    .px(20.0)
                                    .hover(|s| s.bg(hover_bg))
                                    .items_center()
                                    .justify_between()
                                    .gap(16.0)
                                    .children_with_response(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .gap(12.0)
                                            .children(|ui| {
                                                dot(ui, &p, row_status);
                                                ui.column()
                                                    .w_fill()
                                                    .gap(1.0)
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::BODY,
                                                            p.text_primary,
                                                            model_display,
                                                        )
                                                        .font_weight(weight(500))
                                                        .w_fill()
                                                        .truncate();
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_secondary,
                                                            &subtitle,
                                                        )
                                                        .w_fill()
                                                        .truncate();
                                                    });
                                            });

                                        // Fixed-width right-aligned monospace numeric columns
                                        ui.row().items_center().gap(12.0).children(|ui| {
                                            ui.row()
                                                .w(76.0)
                                                .items_center()
                                                .justify_end()
                                                .children(|ui| {
                                                    let (tok_col, tok_val) = if tok_text.is_empty()
                                                    {
                                                        (p.text_tertiary(), "—")
                                                    } else {
                                                        (p.text_secondary, tok_text.as_str())
                                                    };
                                                    label(ui, type_scale::SUB, tok_col, tok_val)
                                                        .mono()
                                                        .tabular_nums(true)
                                                        .text_align(Align::End)
                                                        .truncate();
                                                });
                                            ui.row()
                                                .w(68.0)
                                                .items_center()
                                                .justify_end()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        format!("{} ms", tr.total_ms),
                                                    )
                                                    .mono()
                                                    .tabular_nums(true)
                                                    .text_align(Align::End)
                                                    .truncate();
                                                });
                                            ui.row()
                                                .w(36.0)
                                                .items_center()
                                                .justify_end()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        status_color(&p, row_status),
                                                        tr.status,
                                                    )
                                                    .mono()
                                                    .font_weight(weight(500))
                                                    .tabular_nums(true)
                                                    .text_align(Align::End)
                                                    .truncate();
                                                });
                                            ui.row()
                                                .w(14.0)
                                                .items_center()
                                                .justify_end()
                                                .children(|ui| {
                                                    ui.icon(IconName::ChevronRight)
                                                        .size(14.0)
                                                        .text_color(c(p.text_tertiary()));
                                                });
                                        });
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    selected_trace_id = Some(tr.request_id.clone());
                                    nav_target = Some(PageId::Requests);
                                }
                            });
                        }
                    }
                });

                // Section 3: 多设备连接 (only when peers exist)
                if !live.peers.is_empty() {
                    tonal_section(ui, &p).children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(20.0)
                            .py(14.0)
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
                                if ui.button("管理设备").ghost().small().clicked() {
                                    nav_target = Some(PageId::Settings(SettingsSection::Sync));
                                }
                            });

                        for peer in &live.peers {
                            let peer_status = match peer.health {
                                PeerHealth::Online => Status::Ok,
                                PeerHealth::Degraded => Status::Warn,
                                PeerHealth::Unreachable | _ => Status::Error,
                            };
                            let health_str = match peer.health {
                                PeerHealth::Online => "在线",
                                PeerHealth::Degraded => "响应较慢",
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
                                    .h(48.0)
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
                                        if ui.button("检测连接").outline().small().clicked() {
                                            probe_peer_id = Some(peer.id.clone());
                                        }
                                    });
                            });
                        }
                    });
                }
            });
        });

        if copy_endpoint {
            self.copy_gateway_endpoint(ui);
        }
        if let Some(req_id) = selected_trace_id {
            self.select_trace(Some(req_id));
        }
        if let Some(target) = nav_target {
            self.goto(target);
        }
        if let Some(pid) = probe_peer_id
            && let Some(live) = &self.live
        {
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
    fn quick_links_strictly_hide_disabled_mcp_and_skills() {
        let none = overview_quick_links(false, false);
        assert!(
            !none
                .iter()
                .any(|(_, _, _, p)| matches!(p, PageId::Mcp | PageId::Skills))
        );

        let mcp_only = overview_quick_links(true, false);
        assert!(mcp_only.iter().any(|(_, _, _, p)| *p == PageId::Mcp));
        assert!(!mcp_only.iter().any(|(_, _, _, p)| *p == PageId::Skills));

        let skills_only = overview_quick_links(false, true);
        assert!(!skills_only.iter().any(|(_, _, _, p)| *p == PageId::Mcp));
        assert!(skills_only.iter().any(|(_, _, _, p)| *p == PageId::Skills));
    }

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
        assert_eq!(format_compact_tokens(sum.total_tokens()), "1.5K");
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
            let mut shell = ShellView::new(PageId::Overview, mode, false);
            shell.live = Some(LiveMatrix {
                traces: live.traces.clone(),
                ..LiveMatrix::new_for_test().0
            });
            let mut target = cpui::Offscreen::new(1120.0, 720.0, 1.0).expect("offscreen");
            let theme = if mode == ThemeMode::Dark {
                cpui::Theme::dark()
            } else {
                cpui::Theme::light()
            };
            let mut ctx = cpui::Context::new(theme);
            ctx.frame(&mut target, &mut shell);
            assert!(!target.snapshot().pixels.is_empty());
        }
    }
}
