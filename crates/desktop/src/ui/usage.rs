//! 实时「用量与日志」页（02-layout.md §4.6）：后端 SSE 实时推送、Token/Cache/TTFT 遥测、自适应已配 Key 配额卡片、跨节点追踪与日志流。

use gpui_kit::component::{Icon, IconName};
use zenpie_api::{
    ObserverCircuitState, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow,
};

use super::components::{
    ColSpec, aligned_table, c, dot, empty_state_card, mono, mono_chip, page_header_bar,
    scroll_column, section_heading, status_pill, subtle_pill, surface_card, text,
};
use super::state::{LiveMatrix, format_synced_ago, pipeline_status_to_config};
use super::*;
use crate::federation::TraceRow;
use crate::session::Command;

/// 桌面端「用量与日志」页实时遥测聚合摘要（纯函数，便于单测）。
#[derive(Debug, Clone, Default, PartialEq)]
struct UsageTelemetrySummary {
    total_requests: usize,
    inference_requests: usize,
    mcp_requests: usize,
    has_token_data: bool,
    has_cache_data: bool,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cache_hit_rate_pct: Option<f64>,
    avg_ttft_ms: Option<u64>,
    p50_ttft_ms: Option<u64>,
    avg_latency_ms: Option<u64>,
    output_tokens_per_sec: Option<f64>,
}

impl UsageTelemetrySummary {
    fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    fn from_traces(traces: &[TraceRow]) -> Self {
        let mut s = Self {
            total_requests: traces.len(),
            ..Self::default()
        };
        let mut ttfts: Vec<u64> = Vec::new();
        let mut latency_sum: u64 = 0;
        let mut tps_tokens: u64 = 0;
        let mut tps_gen_ms: u64 = 0;

        for t in traces {
            if t.kind == "mcp" {
                s.mcp_requests += 1;
                continue;
            }
            s.inference_requests += 1;
            latency_sum = latency_sum.saturating_add(t.total_ms);
            if let Some(ttft) = t.ttft_ms {
                ttfts.push(ttft);
            }
            if let Some(inp) = t.input_tokens {
                s.has_token_data = true;
                s.input_tokens = s.input_tokens.saturating_add(inp);
            }
            if let Some(out) = t.output_tokens {
                s.has_token_data = true;
                s.output_tokens = s.output_tokens.saturating_add(out);
                let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms);
                if out > 0 && gen_ms > 0 {
                    tps_tokens = tps_tokens.saturating_add(out);
                    tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
                }
            }
            if let Some(cr) = t.cache_read_tokens {
                s.has_cache_data = true;
                s.cache_read_tokens = s.cache_read_tokens.saturating_add(cr);
            }
            if let Some(cw) = t.cache_write_tokens {
                s.has_cache_data = true;
                s.cache_write_tokens = s.cache_write_tokens.saturating_add(cw);
            }
        }

        if s.input_tokens > 0 {
            s.cache_hit_rate_pct = Some(
                ((s.cache_read_tokens as f64 / s.input_tokens as f64) * 100.0).clamp(0.0, 100.0),
            );
        }
        if !ttfts.is_empty() {
            ttfts.sort_unstable();
            let sum_ttft: u64 = ttfts.iter().copied().sum();
            s.avg_ttft_ms = Some(sum_ttft / ttfts.len() as u64);
            let mid = ttfts.len() / 2;
            s.p50_ttft_ms = Some(if ttfts.len() % 2 == 1 {
                ttfts[mid]
            } else {
                (ttfts[mid - 1] + ttfts[mid]) / 2
            });
        }
        if s.inference_requests > 0 {
            s.avg_latency_ms = Some(latency_sum / s.inference_requests as u64);
        }
        if tps_tokens > 0 && tps_gen_ms > 0 {
            s.output_tokens_per_sec = Some(tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0));
        }
        s
    }
}

fn effective_gen_ms(ttft_ms: Option<u64>, total_ms: u64) -> u64 {
    match ttft_ms {
        Some(ttft) if total_ms > ttft => total_ms - ttft,
        _ => total_ms,
    }
}

fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms);
    (out > 0 && gen_ms > 0).then(|| out as f64 / (gen_ms as f64 / 1000.0))
}

fn format_token_count(n: u64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.2}", n as f64 / 1_000_000.0);
        format!("{}M", s.trim_end_matches('0').trim_end_matches('.'))
    } else if n >= 1_000 {
        let s = format!("{:.1}", n as f64 / 1_000.0);
        format!("{}K", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        n.to_string()
    }
}

fn format_duration_ms(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.2}", ms as f64 / 1_000.0);
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms} ms")
    }
}

fn format_token_pair(input: Option<u64>, output: Option<u64>) -> String {
    if input.is_none() && output.is_none() {
        return "—".into();
    }
    format!(
        "{} / {}",
        input.map_or_else(|| "—".into(), format_token_count),
        output.map_or_else(|| "—".into(), format_token_count)
    )
}

fn format_cache_pair(read: Option<u64>, write: Option<u64>) -> String {
    if read.is_none() && write.is_none() {
        return "—".into();
    }
    format!(
        "{} / {}",
        format_token_count(read.unwrap_or(0)),
        format_token_count(write.unwrap_or(0))
    )
}

/// 仅展示已配置凭据且支持配额的供应商/区域条目：
/// 自动隐藏 `Unsupported` 与未绑 Key 的 `Unconfigured`（如只绑了 MiniMax CN 时不显示 Global）。
pub(super) fn visible_quota_entries(resp: &ProviderQuotaResponse) -> Vec<&ProviderQuotaEntry> {
    resp.entries
        .iter()
        .filter(|e| {
            !matches!(
                e.status,
                ProviderQuotaStatus::Unsupported | ProviderQuotaStatus::Unconfigured
            )
        })
        .collect()
}

fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
    if let Some(pct) = win.usage_percent
        && pct.is_finite()
    {
        return Some((pct / 100.0).clamp(0.0, 1.0) as f32);
    }
    if let (Some(used), Some(limit)) = (win.used, win.limit)
        && used.is_finite()
        && limit.is_finite()
        && limit > 0.0
    {
        return Some((used / limit).clamp(0.0, 1.0) as f32);
    }
    None
}

fn primary_quota_max_ratio(snap: &ProviderQuotaSnapshot) -> f32 {
    snap.windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(quota_window_ratio)
        .fold(0.0_f32, f32::max)
}

fn format_quota_number(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    if (v - v.round()).abs() < 1e-6 {
        return format!("{}", v.round() as i64);
    }
    let abs = v.abs();
    let s = if abs >= 100.0 {
        format!("{v:.1}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
    let cur = currency.unwrap_or("").trim();
    if cur.eq_ignore_ascii_case("usd") || cur == "$" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}${:.4}", amount.abs())
    } else if cur.eq_ignore_ascii_case("cny") || cur.eq_ignore_ascii_case("rmb") || cur == "¥" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}¥{:.2}", amount.abs())
    } else if !cur.is_empty() {
        format!("{} {}", format_quota_number(amount), cur.to_uppercase())
    } else {
        format_quota_number(amount)
    }
}

fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
    if let Some(display) = snap
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(display.to_string());
    }
    snap.balance
        .map(|b| format_quota_money(b, snap.currency.as_deref().or(snap.unit.as_deref())))
}

fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
    let unit_suffix = win
        .unit
        .as_deref()
        .or(unit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    let pct_str = win
        .usage_percent
        .filter(|p| p.is_finite())
        .or_else(|| {
            let (Some(u), Some(l)) = (win.used, win.limit) else {
                return None;
            };
            (u.is_finite() && l.is_finite() && l > 0.0).then_some(u / l * 100.0)
        })
        .map(|p| format!("{}%", format_quota_number(p)));

    match (win.used, win.limit) {
        (Some(u), Some(l)) => {
            let base = format!(
                "{} / {}{}",
                format_quota_number(u),
                format_quota_number(l),
                unit_suffix
            );
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, Some(l)) => {
            let base = format!("上限 {}{}", format_quota_number(l), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (Some(u), None) => {
            let base = format!("已用 {}{}", format_quota_number(u), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, None) => pct_str.unwrap_or_else(|| "—".into()),
    }
}

fn format_quota_reset(win: &ProviderQuotaWindow) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ts) = win
        .resets_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let compact = ts
            .strip_suffix('Z')
            .map(|s| format!("{} UTC", s.replace('T', " ")))
            .unwrap_or_else(|| ts.replace('T', " "));
        parts.push(format!("重置 {compact}"));
    }
    if let Some(rem) = win.remaining_resets {
        parts.push(format!("剩余 {rem} 次重置"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl ShellView {
    /// 实时「用量与日志」页：后端 SSE 实时推送、自适应配额卡片、跨节点追踪与日志流。
    pub(super) fn live_usage(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let total = live.logs.len();
        let warns = live
            .logs
            .iter()
            .filter(|l| l.level.eq_ignore_ascii_case("warn"))
            .count();
        let errs = live
            .logs
            .iter()
            .filter(|l| l.level.eq_ignore_ascii_case("error"))
            .count();
        let tel = UsageTelemetrySummary::from_traces(&live.traces);

        let live_badge = if live.sse_connected {
            status_pill(p, Status::Ok, "实时推送已连接")
        } else if live.status == Status::Error {
            status_pill(p, Status::Error, "推送断开 · 重连中")
        } else {
            status_pill(p, Status::Warn, "正在建立推送…")
        };

        let subtitle = live
            .usage_last_refreshed
            .map(|ts| {
                format!(
                    "由后端 SSE 实时推送日志与调用链 · 最近更新 {}",
                    format_synced_ago(Some(ts))
                )
            })
            .unwrap_or_else(|| "由后端 SSE 实时推送日志、调用链与已配 Key 供应商配额".to_string());

        let header = page_header_bar(
            p,
            "用量与日志",
            Some(subtitle.into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(live_badge)
                    .child(
                        Button::new("usage-quota-refresh")
                            .label(if live.provider_quotas_loading {
                                "查询上游配额中…"
                            } else {
                                "刷新上游配额"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.provider_quotas_loading = true;
                                    let _ = live.tx.send(Command::RefreshProviderQuotas);
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
        );

        let filters = self.segmented(
            "usage-log-level",
            &[
                "全部".to_string(),
                "INFO".to_string(),
                "WARN".to_string(),
                "ERROR".to_string(),
            ],
            live.log_filter,
            |this, i, _, _| {
                if let Some(live) = &mut this.live {
                    live.log_filter = i;
                }
            },
            cx,
        );

        let filtered: Vec<Vec<String>> = live
            .logs
            .iter()
            .filter(|l| match live.log_filter {
                1 => l.level.eq_ignore_ascii_case("info"),
                2 => l.level.eq_ignore_ascii_case("warn"),
                3 => l.level.eq_ignore_ascii_case("error"),
                _ => true,
            })
            .take(120)
            .map(|l| {
                vec![
                    l.plugin.clone(),
                    l.level.to_uppercase(),
                    l.target.clone(),
                    l.message.clone(),
                ]
            })
            .collect();

        let token_headline = if tel.has_token_data {
            format_token_count(tel.total_tokens())
        } else {
            "0".into()
        };
        let token_note = if tel.has_token_data {
            format!(
                "入 {} · 出 {}",
                format_token_count(tel.input_tokens),
                format_token_count(tel.output_tokens)
            )
        } else {
            "等待推理请求上报用量".into()
        };

        let (cache_headline, cache_fg, cache_st) = match tel.cache_hit_rate_pct {
            Some(rate) if rate >= 50.0 => (format!("{rate:.1}%"), p.ok, Status::Ok),
            Some(rate) if rate > 0.0 => (format!("{rate:.1}%"), p.accent_text(), Status::Ok),
            Some(rate) => (format!("{rate:.1}%"), p.text_primary, Status::Idle),
            None => ("—".into(), p.text_primary, Status::Idle),
        };
        let cache_note = if tel.has_cache_data || tel.has_token_data {
            format!(
                "读 {} · 写 {}",
                format_token_count(tel.cache_read_tokens),
                format_token_count(tel.cache_write_tokens)
            )
        } else {
            "支持 OpenAI / Claude / Gemini".into()
        };

        let ttft_headline = tel
            .avg_ttft_ms
            .map(format_duration_ms)
            .unwrap_or_else(|| "—".into());
        let ttft_note = match (tel.p50_ttft_ms, tel.avg_latency_ms) {
            (Some(p50), Some(avg)) => {
                format!(
                    "P50 {} · 均耗 {}",
                    format_duration_ms(p50),
                    format_duration_ms(avg)
                )
            }
            (None, Some(avg)) => format!("均耗 {}", format_duration_ms(avg)),
            _ => "等待推理响应首字耗时".into(),
        };
        let ttft_st = match tel.avg_ttft_ms {
            Some(ms) if ms >= 5_000 => Status::Warn,
            Some(_) => Status::Ok,
            None => Status::Idle,
        };

        let (speed_headline, speed_note) = match tel.output_tokens_per_sec {
            Some(tps) => (
                format!("{tps:.1} tok/s"),
                format!(
                    "推理 {} · MCP {} · 错误 {}",
                    tel.inference_requests, tel.mcp_requests, errs
                ),
            ),
            None => (
                format!("{} 次", tel.total_requests),
                format!(
                    "推理 {} · MCP {} · 日志 {}",
                    tel.inference_requests, tel.mcp_requests, total
                ),
            ),
        };
        let speed_st = if errs > 0 {
            Status::Error
        } else if warns > 0 {
            Status::Warn
        } else if tel.total_requests > 0 {
            Status::Ok
        } else {
            Status::Idle
        };

        let kpis = [
            (
                "总 Token",
                token_headline,
                token_note,
                p.text_primary,
                if tel.has_token_data {
                    Status::Ok
                } else {
                    Status::Idle
                },
                IconName::Cpu,
            ),
            (
                "Cache 命中",
                cache_headline,
                cache_note,
                cache_fg,
                cache_st,
                IconName::HardDrive,
            ),
            (
                "首字速度 (TTFT)",
                ttft_headline,
                ttft_note,
                p.text_primary,
                ttft_st,
                IconName::ChartPie,
            ),
            (
                "输出速率 & 请求",
                speed_headline,
                speed_note,
                if errs > 0 { p.error } else { p.text_primary },
                speed_st,
                IconName::Network,
            ),
        ];

        let mut summary = div().w_full().flex().gap(px(12.));
        for (label, val, note, fg, st, icon) in kpis {
            summary = summary.child(
                surface_card(p)
                    .flex_1()
                    .min_w_0()
                    .p(px(16.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, label))
                            .child(
                                Icon::new(icon)
                                    .size(px(15.))
                                    .text_color(c(p.text_tertiary())),
                            ),
                    )
                    .child(text(type_scale::METRIC, fg, val))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, st))
                            .child(
                                text(type_scale::SUB, p.text_secondary, note)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    ),
            );
        }

        let trace_rows: Vec<Vec<String>> = live
            .traces
            .iter()
            .take(40)
            .map(|t| {
                let mut model_prov = if t.kind == "mcp" {
                    format!("MCP · {}", t.target)
                } else if t.provider != "—" && !t.provider.is_empty() {
                    format!("{} · {}", t.target, t.provider)
                } else {
                    t.target.clone()
                };
                if t.cross_zone_fallback {
                    model_prov.push_str("  ⚠ 跨域回退");
                }
                let dur_tps = match trace_output_tps(t) {
                    Some(tps) => format!("{} · {:.0}/s", format_duration_ms(t.total_ms), tps),
                    None => format_duration_ms(t.total_ms),
                };
                vec![
                    model_prov,
                    format_token_pair(t.input_tokens, t.output_tokens),
                    format_cache_pair(t.cache_read_tokens, t.cache_write_tokens),
                    t.ttft_ms
                        .map(format_duration_ms)
                        .unwrap_or_else(|| "—".into()),
                    dur_tps,
                    t.status.to_string(),
                ]
            })
            .collect();

        let traces = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Network,
                format!("请求追踪与用量明细（{}）", live.traces.len()),
                Some(
                    text(
                        type_scale::SUB,
                        p.text_secondary,
                        "实时统计模型、Token、Cache 命中、首字速度与总耗时",
                    )
                    .into_any_element(),
                ),
            ))
            .child(if trace_rows.is_empty() {
                empty_state_card(
                    p,
                    IconName::Network,
                    "暂无请求追踪",
                    "发起推理或 MCP 工具调用后，后端将通过 SSE 实时推送 Token、Cache、首字速度与耗时。",
                    None,
                )
            } else {
                let cols = [
                    ColSpec::flex("模型 / 供应商"),
                    ColSpec::fixed_mono("Token (入/出)", 128.0),
                    ColSpec::fixed_mono("Cache (读/写)", 124.0),
                    ColSpec::fixed_mono("首字 TTFT", 88.0),
                    ColSpec::fixed_mono("总耗时 · 速率", 132.0),
                    ColSpec::fixed("状态", 72.0),
                ];
                aligned_table(p, &cols, &trace_rows, cx)
            });

        let logs_section = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(section_heading(
                        p,
                        IconName::FileText,
                        format!("脱敏运行日志（{}）", filtered.len()),
                        None,
                    ))
                    .child(filters),
            )
            .child(if filtered.is_empty() {
                empty_state_card(
                    p,
                    IconName::FileText,
                    "当前筛选条件下暂无日志",
                    "切换上方日志级别或等待新的网关请求事件。",
                    None,
                )
            } else {
                let cols = [
                    ColSpec::fixed_mono("插件", 136.0),
                    ColSpec::fixed("级别", 88.0),
                    ColSpec::fixed_mono("目标", 164.0),
                    ColSpec::flex("消息（已脱敏）"),
                ];
                aligned_table(p, &cols, &filtered, cx)
            });

        let mut body = scroll_column("live-usage-scroll")
            .gap(px(16.))
            .child(summary)
            .when_some(self.provider_quota_card(live, cx), |d, card| d.child(card));
        if !live.pipeline.observers.is_empty() {
            body = body.child(self.pipeline_observer_card(live, cx));
        }
        body = body.child(traces).child(logs_section);

        self.padded()
            .gap(px(16.))
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// 供应商配额与余额卡片：自适应隐藏 `Unsupported` 与未绑 Key 的 `Unconfigured` 条目。
    fn provider_quota_card(&self, live: &LiveMatrix, cx: &App) -> Option<AnyElement> {
        let p = self.palette();
        let Some(resp) = &live.provider_quotas else {
            if !live.provider_quotas_loading {
                return None;
            }
            return Some(
                surface_card(p)
                    .p(px(16.))
                    .child(section_heading(
                        p,
                        IconName::ChartPie,
                        "供应商配额与余额",
                        Some(
                            text(
                                type_scale::SUB,
                                p.text_secondary,
                                "正在查询已配 Key 的供应商配额…",
                            )
                            .into_any_element(),
                        ),
                    ))
                    .into_any_element(),
            );
        };

        let visible = visible_quota_entries(resp);
        if visible.is_empty() {
            return None;
        }

        let sync_note = if live.provider_quotas_loading {
            format!("{} · 刷新中…", format_synced_ago(Some(resp.fetched_at)))
        } else {
            format_synced_ago(Some(resp.fetched_at))
        };

        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::ChartPie,
                format!("供应商配额与余额（{}）", visible.len()),
                Some(text(type_scale::SUB, p.text_secondary, sync_note).into_any_element()),
            ));

        for entry in visible {
            let title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let id_tag = format!("{}/{}", entry.plugin_id, entry.provider_id);

            let (status_dot, tier_badge, right_badge) = match entry.status {
                ProviderQuotaStatus::Ok => {
                    let snap = entry.quota.as_ref();
                    let max_ratio = snap.map_or(0.0_f32, primary_quota_max_ratio);
                    let warn = snap.is_some_and(|s| {
                        s.healthy == Some(false)
                            || s.warning.as_deref().is_some_and(|w| !w.trim().is_empty())
                            || s.balance.is_some_and(|b| b < 0.0)
                            || max_ratio >= 0.85
                    });
                    let st = if warn { Status::Warn } else { Status::Ok };
                    let tier = snap.and_then(|s| {
                        s.tier
                            .as_deref()
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(ToOwned::to_owned)
                    });
                    let right = snap.and_then(|s| {
                        if let Some(bal) = format_quota_balance(s) {
                            let color = if s.balance.is_some_and(|b| b < 0.0) {
                                p.error
                            } else {
                                p.text_primary
                            };
                            Some(
                                text((16., 600, 22.), color, bal)
                                    .font_family(cx.theme().mono_font_family.clone()),
                            )
                        } else {
                            s.account_status
                                .as_deref()
                                .map(str::trim)
                                .filter(|v| !v.is_empty())
                                .map(|v| subtle_pill(p, v.to_string()))
                        }
                    });
                    (st, tier, right)
                }
                ProviderQuotaStatus::Error => (
                    Status::Error,
                    None,
                    Some(status_pill(p, Status::Error, "查询失败")),
                ),
                ProviderQuotaStatus::Unconfigured | ProviderQuotaStatus::Unsupported | _ => {
                    continue;
                }
            };

            let mut header_left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(dot(p, status_dot))
                .child(text(type_scale::GROUP, p.text_primary, title));
            if let Some(tier) = tier_badge {
                header_left = header_left.child(subtle_pill(p, tier));
            }
            header_left = header_left.child(mono_chip(p, id_tag, cx));

            let mut item = div()
                .pt(px(12.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .child(header_left)
                        .when_some(right_badge, |d, badge| d.child(badge.flex_none())),
                );

            match entry.status {
                ProviderQuotaStatus::Ok => {
                    if let Some(snap) = &entry.quota {
                        if let Some(warn) = snap
                            .warning
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            item = item.child(text(type_scale::SUB, p.warn, format!("⚠ {warn}")));
                        }

                        let mut meta_parts: Vec<String> = Vec::new();
                        if let Some(top_up) = snap.top_up {
                            meta_parts.push(format!(
                                "充值余额 {}",
                                format_quota_money(top_up, snap.currency.as_deref())
                            ));
                        }
                        if let Some(bonus) = snap.bonus {
                            meta_parts.push(format!(
                                "赠金 {}",
                                format_quota_money(bonus, snap.currency.as_deref())
                            ));
                        }
                        if let Some(status) = snap
                            .account_status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            && format_quota_balance(snap).is_some()
                        {
                            meta_parts.push(format!("状态 {status}"));
                        }
                        if let Some(exp) = snap
                            .expires_at
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            meta_parts.push(format!("到期 {}", exp.replace('T', " ")));
                        }
                        if !meta_parts.is_empty() {
                            item = item.child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                meta_parts.join(" · "),
                            ));
                        }

                        for win in &snap.windows {
                            let ratio = quota_window_ratio(win);
                            let detail = format_quota_window_detail(win, snap.unit.as_deref());
                            let reset = format_quota_reset(win);
                            let mut left = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div().w(px(132.)).flex_none().child(
                                        text(type_scale::SUB, p.text_secondary, win.name.clone())
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                                );
                            if let Some(r) = ratio {
                                let bar_color = if r >= 0.95 {
                                    p.error
                                } else if r >= 0.80 {
                                    p.warn
                                } else {
                                    p.accent
                                };
                                let fill_w = (180.0_f32 * r).round().clamp(0.0, 180.0);
                                left = left.child(
                                    div()
                                        .w(px(180.))
                                        .h(px(7.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(p.hairline))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .w(px(fill_w))
                                                .h_full()
                                                .rounded_full()
                                                .bg(c(bar_color)),
                                        ),
                                );
                            }
                            left = left.child(mono(p.text_primary, detail, cx));
                            item = item.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(left)
                                    .when_some(reset, |d, r| {
                                        d.child(
                                            text(type_scale::SUB, p.text_secondary, r).flex_none(),
                                        )
                                    }),
                            );
                        }
                    }
                }
                ProviderQuotaStatus::Error => {
                    let err = entry
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("查询供应商配额失败，请稍后重试。");
                    item = item.child(text(type_scale::SUB, p.error, err.to_string()));
                }
                _ => {}
            }

            card = card.child(item);
        }

        Some(card.into_any_element())
    }

    fn pipeline_observer_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "观测器（Observers · 异步只读）",
                Some(
                    subtle_pill(p, format!("{} 个已订阅", live.pipeline.observers.len()))
                        .into_any_element(),
                ),
            ));

        for (idx, obs) in live.pipeline.observers.iter().enumerate() {
            let (st, circuit_desc) = match obs.circuit_state {
                ObserverCircuitState::Open => (Status::Error, "已熔断"),
                ObserverCircuitState::HalfOpen => (Status::Warn, "半开探测"),
                ObserverCircuitState::Closed | _ => {
                    if !obs.active || !obs.enabled {
                        (Status::Idle, "未运行")
                    } else if obs.dropped_events > 0 {
                        (Status::Warn, "队列有丢弃")
                    } else {
                        (Status::Ok, "正常")
                    }
                }
            };
            let flush_id = obs.plugin_id.clone();
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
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
                                    .child(text(type_scale::GROUP, p.text_primary, obs.plugin_id.clone()))
                                    .child(status_pill(p, st, circuit_desc)),
                            )
                            .child(
                                text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "队列 {}/{} · 送达 {} · 丢弃 {} · 熔断丢弃 {} · 订阅 {} 类事件",
                                        obs.queued,
                                        obs.queue_capacity,
                                        obs.delivered_events,
                                        obs.dropped_events,
                                        obs.circuit_open_drops,
                                        obs.events.len()
                                    ),
                                )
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
                            .gap(px(8.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "obs-toggle-{}",
                                    obs.plugin_id
                                )))
                                .label(if obs.enabled { "已启用" } else { "已停用" })
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                                        if let Some(item) = cfg.observers.get_mut(idx) {
                                            item.enabled = !item.enabled;
                                            let _ = live.tx.send(Command::SavePipeline(cfg));
                                        }
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "obs-flush-{}",
                                    obs.plugin_id
                                )))
                                .label("立即刷盘")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let _ = live.tx.send(Command::FlushObserver {
                                            id: flush_id.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn quota_helpers_hide_unsupported_and_unconfigured_and_format_windows() {
        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(ProviderQuotaSnapshot {
                        display: Some("$12.3456".into()),
                        unit: Some("Flows".into()),
                        windows: vec![
                            ProviderQuotaWindow {
                                name: "5 小时".into(),
                                used: Some(300.0),
                                limit: Some(1000.0),
                                usage_percent: Some(30.0),
                                resets_at: Some("2026-12-09T12:00:00Z".into()),
                                remaining_resets: Some(2),
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "月度上限".into(),
                                used: None,
                                limit: Some(20000.0),
                                usage_percent: None,
                                resets_at: None,
                                remaining_resets: None,
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "Video · 24 hours".into(),
                                used: Some(10.0),
                                limit: Some(10.0),
                                usage_percent: Some(100.0),
                                unit: Some("videos".into()),
                                aside: true,
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-minimax".into(),
                    provider_id: "minimax-global".into(),
                    label: "MiniMax Global".into(),
                    status: ProviderQuotaStatus::Unconfigured,
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "openai".into(),
                    label: "OpenAI".into(),
                    status: ProviderQuotaStatus::Unsupported,
                    ..Default::default()
                },
            ],
        };
        let visible = visible_quota_entries(&resp);
        assert_eq!(
            visible.len(),
            1,
            "未绑定 Key 的 Unconfigured 与 Unsupported 均应隐藏"
        );
        assert_eq!(visible[0].plugin_id, "provider-zenmux");

        let snap = visible[0].quota.as_ref().expect("snapshot");
        assert_eq!(format_quota_balance(snap).as_deref(), Some("$12.3456"));
        assert_eq!(quota_window_ratio(&snap.windows[0]), Some(0.3));
        assert_eq!(quota_window_ratio(&snap.windows[1]), None);
        assert_eq!(
            format_quota_window_detail(&snap.windows[0], snap.unit.as_deref()),
            "300 / 1000 Flows · 30%"
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[1], snap.unit.as_deref()),
            "上限 20000 Flows"
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[2], snap.unit.as_deref()),
            "10 / 10 videos · 100%"
        );
        assert_eq!(primary_quota_max_ratio(snap), 0.3);
        assert_eq!(
            format_quota_reset(&snap.windows[0]).as_deref(),
            Some("重置 2026-12-09 12:00:00 UTC · 剩余 2 次重置")
        );
        assert_eq!(format_quota_reset(&snap.windows[1]), None);
    }

    #[core::prelude::v1::test]
    fn telemetry_summary_and_formatters_compute_cache_hit_ttft_and_tps() {
        let rows = vec![
            TraceRow {
                request_id: "req_1".into(),
                kind: "inference".into(),
                agent: "claude".into(),
                target: "claude-sonnet-4".into(),
                provider: "zenmux".into(),
                status: 200,
                total_ms: 2_400,
                ttft_ms: Some(400),
                input_tokens: Some(1_000),
                output_tokens: Some(200),
                cache_read_tokens: Some(800),
                cache_write_tokens: Some(100),
                chain: "claude → zenmux".into(),
                cross_zone_fallback: false,
                linked: false,
                ..TraceRow::default()
            },
            TraceRow {
                request_id: "req_2".into(),
                kind: "inference".into(),
                agent: "codex".into(),
                target: "glm-4.7".into(),
                provider: "glm".into(),
                status: 200,
                total_ms: 1_200,
                ttft_ms: Some(200),
                input_tokens: Some(1_000),
                output_tokens: Some(100),
                cache_read_tokens: Some(400),
                cache_write_tokens: None,
                chain: "codex → glm".into(),
                cross_zone_fallback: false,
                linked: false,
                ..TraceRow::default()
            },
            TraceRow {
                request_id: "req_3".into(),
                kind: "mcp".into(),
                agent: "claude".into(),
                target: "web_search".into(),
                provider: "MCP".into(),
                status: 200,
                total_ms: 350,
                ttft_ms: None,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                chain: "claude → MCP".into(),
                cross_zone_fallback: false,
                linked: false,
                ..TraceRow::default()
            },
        ];

        let sum = UsageTelemetrySummary::from_traces(&rows);
        assert_eq!(sum.total_requests, 3);
        assert_eq!(sum.inference_requests, 2);
        assert_eq!(sum.mcp_requests, 1);
        assert_eq!(sum.total_tokens(), 2_300);
        assert_eq!(sum.cache_read_tokens, 1_200);
        assert_eq!(sum.cache_write_tokens, 100);
        assert_eq!(sum.cache_hit_rate_pct, Some(60.0));
        assert_eq!(sum.avg_ttft_ms, Some(300));
        assert_eq!(sum.p50_ttft_ms, Some(300));
        assert_eq!(sum.avg_latency_ms, Some(1_800));
        // 300 output tokens / (2000 + 1000)ms = 100.0 tok/s
        assert!((sum.output_tokens_per_sec.expect("tps") - 100.0).abs() < 1e-6);

        assert_eq!(format_token_count(950), "950");
        assert_eq!(format_token_count(12_400), "12.4K");
        assert_eq!(format_token_count(2_000_000), "2M");
        assert_eq!(format_duration_ms(420), "420 ms");
        assert_eq!(format_duration_ms(2_400), "2.4 s");
        assert_eq!(format_token_pair(Some(1_200), Some(180)), "1.2K / 180");
        assert_eq!(format_cache_pair(Some(800), None), "800 / 0");
        assert_eq!(format_cache_pair(None, None), "—");
    }
}
