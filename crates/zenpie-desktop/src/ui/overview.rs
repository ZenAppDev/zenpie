//! Live Overview page (`总览`): Google Material 3 tonal metrics, local service status,
//! recent request traces, and multi-device connections.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::{Icon, IconName};
use zenpie_api::PeerHealth;

use super::components::{
    c, dot, hairline_h, mask_account, metric_text, page_header_bar, scroll_column, section_divider,
    status_color, text, tonal_section, weight,
};
use super::motion::state_layer_hover;
use super::state::LiveMatrix;
use super::*;
use crate::federation::TraceRow;
use crate::session::Command;

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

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

/// Build the ordered list of Overview quick links strictly honoring MCP & Skills visibility flags.
fn count_detected_agents(agent_rows: &[crate::session::LiveAgentRow]) -> (usize, usize) {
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

fn overview_quick_links(
    mcp_enabled: bool,
    skills_enabled: bool,
) -> Vec<(&'static str, &'static str, IconName, PageId)> {
    let mut links = vec![
        ("ov-q-agents", "配置 AI 工具", IconName::Bot, PageId::Agents),
        (
            "ov-q-providers",
            "模型供应商",
            IconName::Cpu,
            PageId::Providers,
        ),
        (
            "ov-q-routing",
            "路由与限制",
            IconName::Replace,
            PageId::Routing,
        ),
    ];
    if mcp_enabled {
        links.push(("ov-q-mcp", "MCP 工具", IconName::Network, PageId::Mcp));
    }
    if skills_enabled {
        links.push(("ov-q-skills", "技能库", IconName::BookOpen, PageId::Skills));
    }
    links.push((
        "ov-q-usage",
        "用量与额度",
        IconName::ChartPie,
        PageId::Usage,
    ));
    links
}

impl ShellView {
    /// Live `总览` page: opens directly into workspace metrics, local service status,
    /// recent request traces, and optional multi-device connections.
    pub(super) fn live_overview(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let now_ms = zenpie_x::now_unix_secs().saturating_mul(1000);
        let today = summarize_today_traces(&live.traces, now_ms);
        let hide_accounts = self.hide_accounts();

        let (_endpoint_url, gw_status) = self.gateway_endpoint_and_status();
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

        let header_status = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(dot(p, gw_status))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                service_status_label,
            ))
            .into_any_element();

        let header = page_header_bar(p, "总览", None, Some(header_status));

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

        let (active_agents, synced_agents) = count_detected_agents(&live.agent_rows);
        let connected_agents = active_agents;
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

        let hover_bg = state_layer_hover(p, false);
        let mut metric_strip = tonal_section(p).flex_row().overflow_hidden();
        for (idx, (id, label, value, sub, target)) in metric_cells.into_iter().enumerate() {
            if idx > 0 {
                metric_strip = metric_strip.child(
                    div()
                        .w(px(1.))
                        .my(px(14.))
                        .flex_none()
                        .bg(c(p.outline_variant())),
                );
            }
            metric_strip = metric_strip.child(
                div()
                    .id(id)
                    .flex_1()
                    .min_w_0()
                    .px(px(20.))
                    .py(px(18.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(type_scale::SUB, p.text_secondary, label))
                    .child(metric_text(p.text_primary, value))
                    .child(
                        text(type_scale::SUB, p.text_tertiary(), sub)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.goto(target.clone());
                        cx.notify();
                    })),
            );
        }

        // ------------------------------------------------------------ Section 1: 本地服务状态
        let copy_bg = if self.gateway_copied {
            c(p.primary_container())
        } else {
            c(p.surface_container_high())
        };
        let copy_fg = if self.gateway_copied {
            p.on_primary_container()
        } else {
            p.text_primary
        };

        let quick_links = overview_quick_links(self.is_mcp_enabled(), self.is_skills_enabled());
        let mut quick_row = div().flex().flex_wrap().items_center().gap(px(8.));
        for (id, label, icon, page) in quick_links {
            quick_row = quick_row.child(
                div()
                    .id(id)
                    .h(px(34.))
                    .px(px(14.))
                    .rounded_full()
                    .bg(c(p.surface_container_high()))
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        Icon::new(icon)
                            .size(px(14.))
                            .text_color(c(p.text_secondary)),
                    )
                    .child(
                        text(type_scale::SUB, p.text_primary, label)
                            .font_weight(weight(500))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.goto(page.clone());
                        cx.notify();
                    })),
            );
        }

        let service_section = tonal_section(p)
            .p(px(20.))
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::GROUP, p.text_primary, "网关状态"))
                            .child(dot(p, gw_status))
                            .child(text(type_scale::SUB, p.text_secondary, service_detail)),
                    )
                    .child(
                        div()
                            .id("ov-copy-endpoint")
                            .h(px(34.))
                            .px(px(14.))
                            .rounded_full()
                            .bg(copy_bg)
                            .hover(move |d| d.bg(state_layer_hover(p, self.gateway_copied)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(
                                    type_scale::SUB,
                                    copy_fg,
                                    if self.gateway_copied {
                                        "已复制接入地址"
                                    } else {
                                        "复制接入地址"
                                    },
                                )
                                .font_weight(weight(500))
                                .whitespace_nowrap(),
                            )
                            .child(
                                Icon::new(if self.gateway_copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .size(px(13.))
                                .text_color(c(copy_fg)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.copy_gateway_endpoint(cx);
                            })),
                    ),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(type_scale::SUB, p.text_secondary, "常用入口"))
                    .child(quick_row),
            );

        // ------------------------------------------------------------ Section 2: 最近请求速览
        let mut recent_section = tonal_section(p).overflow_hidden().child(
            div()
                .px(px(20.))
                .py(px(16.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(type_scale::GROUP, p.text_primary, "最近请求速览"))
                .child(
                    Button::new("ov-view-all-requests")
                        .label("查看全部请求记录")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Requests);
                            cx.notify();
                        })),
                ),
        );

        if live.traces.is_empty() {
            recent_section = recent_section.child(hairline_h(p)).child(
                div()
                    .px(px(20.))
                    .py(px(28.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .child(text(type_scale::BODY, p.text_primary, "还没有请求记录"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "通过任意 AI 工具发起对话后，最近的模型请求和耗时都会显示在这里。",
                    )),
            );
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
                    .filter(|s| !s.trim().is_empty())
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
                let req_id = tr.request_id.clone();

                recent_section = recent_section.child(hairline_h(p)).child(
                    div()
                        .id(SharedString::from(format!("ov-trace-{idx}")))
                        .h(px(52.))
                        .px(px(20.))
                        .cursor_pointer()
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
                                .gap(px(12.))
                                .child(dot(p, row_status))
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
                                                model_display.to_string(),
                                            )
                                            .font_weight(weight(500))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                        )
                                        .child(
                                            text(type_scale::SUB, p.text_secondary, subtitle)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .debug_selector(move || format!("ov-trace-tok-{idx}"))
                                        .w(px(72.))
                                        .flex_none()
                                        .flex()
                                        .justify_end()
                                        .child(
                                            text(
                                                type_scale::SUB,
                                                if tok_text.is_empty() {
                                                    p.text_tertiary()
                                                } else {
                                                    p.text_secondary
                                                },
                                                if tok_text.is_empty() {
                                                    "—".to_string()
                                                } else {
                                                    tok_text
                                                },
                                            )
                                            .font_features(TABULAR_NUMS.clone())
                                            .whitespace_nowrap(),
                                        ),
                                )
                                .child(
                                    div()
                                        .debug_selector(move || format!("ov-trace-ms-{idx}"))
                                        .w(px(68.))
                                        .flex_none()
                                        .flex()
                                        .justify_end()
                                        .child(
                                            text(
                                                type_scale::SUB,
                                                p.text_secondary,
                                                format!("{} ms", tr.total_ms),
                                            )
                                            .font_features(TABULAR_NUMS.clone())
                                            .whitespace_nowrap(),
                                        ),
                                )
                                .child(
                                    div()
                                        .debug_selector(move || format!("ov-trace-status-{idx}"))
                                        .w(px(36.))
                                        .flex_none()
                                        .flex()
                                        .justify_end()
                                        .child(
                                            text(
                                                type_scale::SUB,
                                                status_color(p, row_status),
                                                tr.status.to_string(),
                                            )
                                            .font_weight(weight(500))
                                            .font_features(TABULAR_NUMS.clone())
                                            .whitespace_nowrap(),
                                        ),
                                )
                                .child(
                                    div().w(px(14.)).flex_none().flex().justify_end().child(
                                        Icon::new(IconName::ChevronRight)
                                            .size(px(14.))
                                            .text_color(c(p.text_tertiary())),
                                    ),
                                ),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.select_trace(Some(req_id.clone()), cx);
                            this.goto(PageId::Requests);
                            cx.notify();
                        })),
                );
            }
        }

        // ------------------------------------------------------------ Section 3: 多设备连接 (only when peers exist)
        let peer_section = (!live.peers.is_empty()).then(|| {
            let mut section = tonal_section(p).overflow_hidden().child(
                div()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("多设备连接（{} 台）", live.peers.len()),
                    ))
                    .child(
                        Button::new("ov-manage-peers")
                            .label("管理设备")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Settings(SettingsSection::Sync));
                                cx.notify();
                            })),
                    ),
            );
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
                if self.is_mcp_enabled() && peer.mcp_tool_count > 0 {
                    meta.push_str(&format!(" · {} 个工具", peer.mcp_tool_count));
                }
                let pid_probe = peer.id.clone();

                section = section.child(hairline_h(p)).child(
                    div()
                        .h(px(52.))
                        .px(px(20.))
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
                                .gap(px(12.))
                                .child(dot(p, peer_status))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(
                                            text(type_scale::BODY, p.text_primary, peer_name)
                                                .font_weight(weight(500))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        )
                                        .child(
                                            text(type_scale::SUB, p.text_secondary, meta)
                                                .font_features(TABULAR_NUMS.clone())
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        ),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("ov-probe-{}", peer.id)))
                                .label("检测连接")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::ProbePeer {
                                            id: pid_probe.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            section
        });

        self.padded()
            .gap(px(16.))
            .child(header)
            .child(
                scroll_column("live-overview-scroll")
                    .gap(px(16.))
                    .child(metric_strip)
                    .child(section_divider(p))
                    .child(service_section)
                    .child(section_divider(p))
                    .child(recent_section)
                    .when_some(peer_section, |d, sec| {
                        d.child(section_divider(p)).child(sec)
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        use crate::session::LiveAgentRow;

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
}
