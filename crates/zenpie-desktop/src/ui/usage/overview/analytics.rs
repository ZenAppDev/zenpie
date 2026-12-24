use super::super::{
    format_billing_mode_label, format_context_part_label, format_duration_ms, format_purpose_label,
    format_time_bucket_label, format_token_count, format_usd,
};
use super::usage_content_avail_w;
use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::charts::{
    AttributionRow, TimeSeriesBar, chart_series_color, render_attribution_bar_rows,
    render_time_series_bar_chart,
};
use crate::ui::components::{
    ContainerDynExt, c, color_dot_label, filter_chip, hairline_h, label, mask_account,
    pointer_on_hover, progress_bar, state_layer_hover, status_color, status_pill, subtle_pill,
    surface_card, weight,
};
use cpui::{Container, Ui};
use cpui_icons::IconName;
use std::collections::BTreeMap;
use zenpie_api::{BudgetStatusDto, UsageBucketDto, UsageSummaryDto, UsageSummaryQuery};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TrendMetric {
    #[default]
    Tokens,
    Cost,
    Requests,
}

impl TrendMetric {
    pub const ALL: [Self; 3] = [Self::Tokens, Self::Cost, Self::Requests];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
            Self::Cost => "费用",
            Self::Requests => "请求数",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BreakdownDimension {
    #[default]
    Purpose,
    Agent,
    Model,
    Provider,
    Route,
    Key,
    BillingMode,
    ContextPart,
    Tool,
}

impl BreakdownDimension {
    pub const ALL: [Self; 9] = [
        Self::Purpose,
        Self::Agent,
        Self::Model,
        Self::Provider,
        Self::Route,
        Self::Key,
        Self::BillingMode,
        Self::ContextPart,
        Self::Tool,
    ];
    const fn meta(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Purpose => ("按用途", Some("purpose")),
            Self::Agent => ("按 Agent", Some("agent")),
            Self::Model => ("按模型", Some("model")),
            Self::Provider => ("按供应商", Some("provider")),
            Self::Route => ("按路由", Some("route")),
            Self::Key => ("按 API Key", Some("key_id")),
            Self::BillingMode => ("按计费模式", Some("billing_mode")),
            Self::ContextPart => ("按上下文构成", None),
            Self::Tool => ("按工具", Some("tool")),
        }
    }
    pub const fn label(self) -> &'static str {
        self.meta().0
    }
    pub const fn filter_key(self) -> Option<&'static str> {
        self.meta().1
    }
}

#[derive(Debug, Default)]
pub struct AnalyticsInteraction {
    pub range_changed: Option<String>,
    pub billing_mode_changed: Option<Option<String>>,
    pub clear_query_filters: bool,
    pub drilldown: Option<(&'static str, String)>,
    pub refresh_all: bool,
}

pub const RANGE_OPTIONS: [(&str, &str); 5] = [
    ("24h", "24h"),
    ("today", "今日"),
    ("7d", "7天"),
    ("30d", "30天"),
    ("all", "全部"),
];

pub const BILLING_OPTIONS: [(Option<&str>, &str); 5] = [
    (None, "全部"),
    (Some("payg"), "按量 PAYG"),
    (Some("subscription"), "订阅"),
    (Some("free"), "免费"),
    (Some("local"), "本地"),
];

const BREAKDOWN_COLS: [(f32, &str); 4] = [
    (68.0, "请求"),
    (84.0, "Token"),
    (96.0, "实付 / 标价"),
    (66.0, "均耗时"),
];

pub fn active_range_key(query: &UsageSummaryQuery) -> &str {
    query
        .range
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("today")
}

pub fn active_range_label(range: &str) -> &'static str {
    RANGE_OPTIONS
        .iter()
        .find(|(k, _)| *k == range)
        .map_or("今日", |(_, l)| *l)
}

pub fn query_has_dimension_filters(q: &UsageSummaryQuery) -> bool {
    [
        &q.billing_mode,
        &q.purpose,
        &q.purpose_tag,
        &q.agent,
        &q.provider,
        &q.model,
        &q.route,
        &q.key_id,
        &q.session_id,
    ]
    .into_iter()
    .any(Option::is_some)
}

fn row_b<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().items_center().justify_between().gap(gap)
}

fn wrap_r<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().flex_wrap().items_center().gap(gap)
}

fn row_m<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().items_center().gap(gap)
}

fn title_pair(ui: &mut Ui<'_>, p: &Palette, title: &str, sub: &str) {
    ui.column().gap(2.0).show(|ui| {
        label(ui, type_scale::GROUP, p.text_primary, title);
        label(ui, type_scale::CAPTION, p.text_tertiary, sub);
    });
}

fn card_box<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette, gap: f32) -> Container<'u, 'a> {
    surface_card(ui, p).p(18.0).gap(gap)
}

fn bucket_toks(b: &UsageBucketDto) -> u64 {
    b.input_tokens.saturating_add(b.output_tokens)
}

fn bucket_cost(b: &UsageBucketDto) -> f64 {
    if b.billed_cost_usd > 0.0 || b.list_cost_usd > 0.0 {
        b.billed_cost_usd
    } else {
        b.estimated_cost_usd
    }
}

fn entry_label(dim: BreakdownDimension, key: &str, b: &UsageBucketDto, hide: bool) -> String {
    if let Some(lbl) = b.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return if matches!(dim, BreakdownDimension::Key) {
            mask_account(lbl, hide)
        } else {
            lbl.into()
        };
    }
    match dim {
        BreakdownDimension::Purpose => format_purpose_label(key),
        BreakdownDimension::BillingMode => format_billing_mode_label(key).into(),
        BreakdownDimension::Agent => {
            let r = crate::agent_labels::resolve_agent_label(key);
            if !r.is_empty() {
                r
            } else if key == "direct" {
                "直接调用".into()
            } else {
                key.into()
            }
        }
        BreakdownDimension::ContextPart => format_context_part_label(key),
        BreakdownDimension::Key => mask_account(key, hide),
        _ => key.into(),
    }
}

fn cost_cell(b: &UsageBucketDto) -> (String, bool) {
    let billed = bucket_cost(b);
    if billed > 0.0 && b.list_cost_usd > billed + 1e-6 {
        (
            format!("{} / {}", format_usd(billed), format_usd(b.list_cost_usd)),
            false,
        )
    } else if billed > 0.0 {
        (format_usd(billed), false)
    } else if b.list_cost_usd > 0.0 {
        (format!("$0 / {}", format_usd(b.list_cost_usd)), false)
    } else if b.unpriced_requests > 0 {
        ("未计价".into(), true)
    } else {
        ("—".into(), false)
    }
}

fn budget_status(level: &str, ratio: f32) -> Status {
    match level.trim().to_ascii_lowercase().as_str() {
        "exceeded" | "critical" | "error" => Status::Error,
        "warn" | "warning" => Status::Warn,
        _ if ratio >= 1.0 => Status::Error,
        _ if ratio >= 0.8 => Status::Warn,
        _ => Status::Ok,
    }
}

#[inline(never)]
fn budget_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    meter: (f32, &str, f32),
    text: String,
    sz: (f32, u16, f32),
    left: &mut dyn FnMut(&mut Ui<'_>),
) {
    let (ratio, level, bar_h) = meter;
    let col = status_color(p, budget_status(level, ratio));
    ui.column().w_fill().gap(bar_h - 1.0).show(|ui| {
        row_b(ui, 8.0).show(|ui| {
            left(ui);
            label(ui, sz, col, text).tabular_nums(true);
        });
        progress_bar(ui, p, ratio, col, bar_h);
    });
}

pub fn render_usage_filter_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    query: &UsageSummaryQuery,
    refreshing: bool,
    out: &mut AnalyticsInteraction,
) {
    let (cur_range, cur_billing) = (active_range_key(query), query.billing_mode.as_deref());
    surface_card(ui, p).px(14.0).py(10.0).gap(10.0).show(|ui| {
        row_b(ui, 10.0).flex_wrap().show(|ui| {
            row_m(ui, 6.0).flex_wrap().show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "时间范围");
                for &(k, txt) in &RANGE_OPTIONS {
                    if filter_chip(ui, p, txt, cur_range == k).clicked() && cur_range != k {
                        out.range_changed = Some(k.into());
                    }
                }
            });
            row_m(ui, 6.0).flex_wrap().show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "计费模式");
                for &(k, txt) in &BILLING_OPTIONS {
                    if filter_chip(ui, p, txt, cur_billing == k).clicked() && cur_billing != k {
                        out.billing_mode_changed = Some(k.map(str::to_string));
                    }
                }
                if query_has_dimension_filters(query) && ui.button("清除筛选").ghost().clicked()
                {
                    out.clear_query_filters = true;
                }
                let btn = ui
                    .button("刷新")
                    .icon(IconName::Refresh)
                    .ghost()
                    .disabled(refreshing);
                if btn.clicked() {
                    out.refresh_all = true;
                }
            });
        });
        let mut pills: Vec<String> = Vec::new();
        if let Some(v) = &query.purpose {
            pills.push(format!("用途: {}", format_purpose_label(v)));
        }
        if let Some(v) = &query.agent {
            pills.push(format!(
                "Agent: {}",
                crate::agent_labels::resolve_agent_label(v)
            ));
        }
        for (lbl, opt) in [
            ("供应商", &query.provider),
            ("模型", &query.model),
            ("路由", &query.route),
            ("密钥", &query.key_id),
        ] {
            if let Some(v) = opt {
                pills.push(format!("{lbl}: {v}"));
            }
        }
        if !pills.is_empty() {
            wrap_r(ui, 6.0).show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "当前筛选");
                for pill in pills {
                    subtle_pill(ui, p, pill);
                }
            });
        }
    });
}

fn draw_analytics_trend(
    ui: &mut Ui<'_>,
    p: &Palette,
    summary: &UsageSummaryDto,
    stacked: bool,
    metric: &mut TrendMetric,
) {
    let sub = format!(
        "{}时间桶分布 · 悬停查看分桶明细",
        active_range_label(&summary.range)
    );
    card_box(ui, p, 12.0)
        .when(!stacked, |c| c.h_fill())
        .show(|ui| {
            row_b(ui, 8.0).flex_wrap().show(|ui| {
                title_pair(ui, p, "用量趋势", &sub);
                row_m(ui, 6.0).flex_wrap().show(|ui| {
                    for m in TrendMetric::ALL {
                        if filter_chip(ui, p, m.label(), *metric == m).clicked() {
                            *metric = m;
                        }
                    }
                });
            });
            let bars: Vec<TimeSeriesBar> = summary
                .timeseries
                .iter()
                .map(|pt| {
                    let label = format_time_bucket_label(pt.bucket_start_ms, pt.bucket_secs);
                    let toks = pt.input_tokens.saturating_add(pt.output_tokens);
                    let (value, secondary_value, formatted_value, detail) = match *metric {
                        TrendMetric::Tokens => (
                            pt.input_tokens as f64,
                            pt.output_tokens as f64,
                            format_token_count(toks),
                            format!(
                                "入 {} · 出 {} · {} 次",
                                format_token_count(pt.input_tokens),
                                format_token_count(pt.output_tokens),
                                pt.requests
                            ),
                        ),
                        TrendMetric::Cost => {
                            let billed = pt.billed_cost_usd.max(0.0);
                            let sub_eq = (pt.list_cost_usd - billed).max(0.0);
                            let fmt = if billed <= 0.0 && sub_eq > 0.0 {
                                format!("折算 {}", format_usd(pt.list_cost_usd))
                            } else {
                                format_usd(billed)
                            };
                            let det = format!(
                                "实付 {} · 标价 {} · {} 次",
                                format_usd(billed),
                                format_usd(pt.list_cost_usd),
                                pt.requests
                            );
                            (billed, sub_eq, fmt, det)
                        }
                        TrendMetric::Requests => {
                            let det = if pt.error_requests > 0 {
                                format!("异常 {} 次", pt.error_requests)
                            } else {
                                format!("{} Token", format_token_count(toks))
                            };
                            let ok = pt.requests.saturating_sub(pt.error_requests) as f64;
                            (
                                ok,
                                pt.error_requests as f64,
                                format!("{} 次", pt.requests),
                                det,
                            )
                        }
                    };
                    TimeSeriesBar {
                        label,
                        value,
                        secondary_value,
                        formatted_value,
                        detail,
                    }
                })
                .collect();
            let (c1, c2, l1, l2) = match *metric {
                TrendMetric::Tokens => (p.accent, chart_series_color(p, 1), "输入", "输出"),
                TrendMetric::Cost => (
                    chart_series_color(p, 2),
                    chart_series_color(p, 7),
                    "实付 PAYG",
                    "订阅折算",
                ),
                TrendMetric::Requests => (p.accent, p.error, "成功", "异常"),
            };
            let _ =
                render_time_series_bar_chart(ui, p, "usage-timeseries", &bars, 300.0, c1, Some(c2));
            ui.row().w_fill().items_center().gap(14.0).show(|ui| {
                color_dot_label(ui, p, c1, l1);
                color_dot_label(ui, p, c2, l2);
            });
        });
}

fn draw_analytics_purpose(
    ui: &mut Ui<'_>,
    p: &Palette,
    summary: &UsageSummaryDto,
    stacked: bool,
    selected_purpose: Option<&str>,
    out: &mut AnalyticsInteraction,
) {
    let mut entries: Vec<_> = summary.by_purpose.iter().collect();
    entries.sort_by(|a, b| {
        bucket_toks(b.1)
            .cmp(&bucket_toks(a.1))
            .then_with(|| b.1.requests.cmp(&a.1.requests))
    });
    let rows: Vec<AttributionRow> = entries
        .into_iter()
        .take(8)
        .enumerate()
        .map(|(i, (k, b))| {
            let (toks, cost) = (bucket_toks(b), bucket_cost(b));
            let secondary_text = if cost > 0.0 {
                format!("{} 次 · {}", b.requests, format_usd(cost))
            } else if toks > 0 {
                format!("{} 次", b.requests)
            } else {
                String::new()
            };
            let (value, formatted_value) = if toks > 0 {
                (toks as f64, format_token_count(toks))
            } else {
                (b.requests as f64, format!("{} 次", b.requests))
            };
            AttributionRow {
                key: k.clone(),
                label: format_purpose_label(k),
                badge: (b.failed_requests > 0).then(|| format!("异常 {}", b.failed_requests)),
                value,
                formatted_value,
                secondary_text,
                color: Some(chart_series_color(p, i)),
            }
        })
        .collect();
    card_box(ui, p, 12.0)
        .when(!stacked, |c| c.h_fill())
        .show(|ui| {
            row_b(ui, 8.0).show(|ui| {
                title_pair(
                    ui,
                    p,
                    "用量用途",
                    "按请求用途归因 · 点击可穿透到对应请求记录",
                );
                if !rows.is_empty() {
                    subtle_pill(ui, p, format!("{} 类用途", summary.by_purpose.len()));
                }
            });
            let empty = "暂无用途归因统计，发起对话或工具调用后自动呈现";
            if let Some(k) = render_attribution_bar_rows(ui, p, &rows, selected_purpose, empty) {
                out.drilldown = Some(("purpose", k));
            }
        });
}

pub fn render_usage_analytics_grid(
    ui: &mut Ui<'_>,
    p: &Palette,
    summary: &UsageSummaryDto,
    sidebar_pref_collapsed: bool,
    trend_metric: &mut TrendMetric,
    selected_purpose: Option<&str>,
    out: &mut AnalyticsInteraction,
) {
    let stacked = usage_content_avail_w(ui.window_size().0, sidebar_pref_collapsed) < 900.0;
    if stacked {
        ui.column().w_fill().gap(size::GRID_GAP).show(|ui| {
            draw_analytics_trend(ui, p, summary, true, trend_metric);
            draw_analytics_purpose(ui, p, summary, true, selected_purpose, out);
        });
    } else {
        ui.grid_cols(12)
            .w_fill()
            .gap(size::GRID_GAP)
            .items_stretch()
            .show(|ui| {
                ui.column()
                    .col_span(7)
                    .w_fill()
                    .min_w(0.0)
                    .show(|ui| draw_analytics_trend(ui, p, summary, false, trend_metric));
                ui.column().col_span(5).w_fill().min_w(0.0).show(|ui| {
                    draw_analytics_purpose(ui, p, summary, false, selected_purpose, out)
                });
            });
    }
}

pub fn render_usage_breakdown_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    summary: &UsageSummaryDto,
    active_dim: &mut BreakdownDimension,
    hide_accounts: bool,
    out: &mut AnalyticsInteraction,
) {
    let map: &BTreeMap<String, UsageBucketDto> = match *active_dim {
        BreakdownDimension::Purpose => &summary.by_purpose,
        BreakdownDimension::Agent => &summary.by_agent,
        BreakdownDimension::Model => &summary.by_model,
        BreakdownDimension::Provider => &summary.by_provider,
        BreakdownDimension::Route => &summary.by_route,
        BreakdownDimension::Key => &summary.by_key,
        BreakdownDimension::BillingMode => &summary.by_billing_mode,
        BreakdownDimension::ContextPart => &summary.by_context_part,
        BreakdownDimension::Tool => &summary.by_tool,
    };
    let is_tool = matches!(*active_dim, BreakdownDimension::Tool);
    let mut expanded = ui.local("usage-breakdown-expanded", || false);
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| {
        if is_tool {
            b.1.requests
                .cmp(&a.1.requests)
                .then_with(|| bucket_toks(b.1).cmp(&bucket_toks(a.1)))
        } else {
            bucket_toks(b.1)
                .cmp(&bucket_toks(a.1))
                .then_with(|| bucket_cost(b.1).total_cmp(&bucket_cost(a.1)))
                .then_with(|| b.1.requests.cmp(&a.1.requests))
        }
    });
    let total_entries = entries.len();
    let total_toks: u64 = entries.iter().map(|(_, b)| bucket_toks(b)).sum();
    let total_reqs: u64 = entries.iter().map(|(_, b)| b.requests).sum();
    let use_toks = !is_tool && total_toks > 0;
    let denom = if use_toks {
        total_toks
    } else {
        total_reqs.max(1)
    } as f64;
    let val_of = |b: &UsageBucketDto| if use_toks { bucket_toks(b) } else { b.requests } as f64;
    let max_val = entries
        .iter()
        .map(|(_, b)| val_of(b))
        .fold(0.0f64, f64::max)
        .max(1.0);
    let hover_bg = state_layer_hover(p, false);
    let can_drill = active_dim.filter_key().is_some();
    let sub = if can_drill {
        "支持 9 维归因切换 · 点击任意行筛选对应请求记录"
    } else {
        "按上下文分区统计累计输入 Token 分布"
    };

    card_box(ui, p, 12.0).show(|ui| {
        row_b(ui, 10.0).flex_wrap().show(|ui| {
            title_pair(ui, p, "多维用量拆解", sub);
            if !entries.is_empty() {
                subtle_pill(ui, p, format!("共 {} 项", entries.len()));
            }
        });
        wrap_r(ui, 6.0).show(|ui| {
            for dim in BreakdownDimension::ALL {
                if filter_chip(ui, p, dim.label(), *active_dim == dim).clicked() {
                    *active_dim = dim;
                }
            }
        });
        hairline_h(ui, p);
        if entries.is_empty() {
            ui.column().w_fill().py(20.0).center().show(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_tertiary,
                    "当前维度下暂无统计记录",
                );
            });
            return;
        }
        row_b(ui, 10.0).px(10.0).show(|ui| {
            ui.row().w_fill().min_w(140.0).show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, active_dim.label());
            });
            row_m(ui, 14.0).show(|ui| {
                for &(w, h) in &BREAKDOWN_COLS {
                    ui.row().w(w).justify_end().show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, h);
                    });
                }
            });
        });

        let limit = if expanded { total_entries } else { 12 };
        ui.column().w_fill().gap(2.0).show(|ui| {
            for (idx, (key, b)) in entries.into_iter().take(limit).enumerate() {
                let row_lbl = entry_label(*active_dim, key, b, hide_accounts);
                let toks = bucket_toks(b);
                let val = val_of(b);
                let pct = (val / denom * 100.0).clamp(0.0, 100.0);
                let dot_hex = chart_series_color(p, idx);
                let (cost_str, unpriced) = cost_cell(b);
                let avg_lat = if b.requests > 0 && b.latency_ms_sum > 0 {
                    format_duration_ms(b.latency_ms_sum / b.requests)
                } else {
                    "—".into()
                };
                let tok_str = if toks > 0 {
                    format_token_count(toks)
                } else {
                    "—".into()
                };
                let cost_fg = if unpriced { p.warn } else { p.text_secondary };
                let cells = [
                    (
                        type_scale::SUB,
                        p.text_secondary,
                        b.requests.to_string(),
                        400,
                    ),
                    (type_scale::SUB, p.text_primary, tok_str, 500),
                    (type_scale::CAPTION, cost_fg, cost_str, 400),
                    (type_scale::CAPTION, p.text_tertiary, avg_lat, 400),
                ];
                let (_, resp) = ui
                    .column()
                    .w_fill()
                    .px(10.0)
                    .py(8.0)
                    .gap(5.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .when(can_drill, |col| col.hover(|s| s.bg(hover_bg)))
                    .show_with_response(|ui| {
                        row_b(ui, 10.0).show(|ui| {
                            row_m(ui, 8.0).w_fill().min_w(140.0).show(|ui| {
                                ui.row().size(7.0, 7.0).rounded_full().bg(c(dot_hex));
                                label(ui, type_scale::SUB, p.text_primary, &row_lbl)
                                    .font_weight(weight(500))
                                    .truncate();
                                let pct_txt = format!("{pct:.1}%");
                                label(ui, type_scale::CAPTION, p.text_tertiary, pct_txt)
                                    .tabular_nums(true);
                            });
                            row_m(ui, 14.0).show(|ui| {
                                for (i, (sz, fg, txt, fw)) in cells.iter().enumerate() {
                                    ui.row().w(BREAKDOWN_COLS[i].0).justify_end().show(|ui| {
                                        let lbl = label(ui, *sz, *fg, txt)
                                            .font_weight(weight(*fw))
                                            .tabular_nums(true);
                                        if i == 3 {
                                            lbl.mono();
                                        } else if i == 2 {
                                            lbl.truncate();
                                        }
                                    });
                                }
                            });
                        });
                        progress_bar(ui, p, (val / max_val) as f32, dot_hex, 4.0);
                    });
                if can_drill {
                    pointer_on_hover(ui, &resp);
                    if resp.clicked()
                        && let Some(fk) = active_dim.filter_key()
                    {
                        out.drilldown = Some((fk, key.clone()));
                    }
                }
            }
        });
        if total_entries > 12 {
            let lbl = if expanded {
                "收起多余项".into()
            } else {
                format!("展开全部 {total_entries} 项（已显示前 12 项）")
            };
            ui.row().w_fill().justify_center().pt(4.0).show(|ui| {
                if ui.button(lbl).ghost().clicked() {
                    expanded = !expanded;
                    ui.local_mut("usage-breakdown-expanded", || false, |s| *s = expanded);
                }
            });
        }
    });
}

pub fn render_budget_inline_bar(ui: &mut Ui<'_>, p: &Palette, budget: &BudgetStatusDto) {
    if !budget.available {
        return;
    }
    let (spent, limit, period_lbl) = match (budget.daily_limit_usd, budget.monthly_limit_usd) {
        (Some(d), _) if d > 0.0 => (budget.today_spent_usd, d, "日预算"),
        (_, Some(m)) if m > 0.0 => (budget.month_spent_usd, m, "月预算"),
        _ => return,
    };
    let ratio = (spent / limit).clamp(0.0, 1.0) as f32;
    let txt = format!("{} / {}", format_usd(spent), format_usd(limit));
    budget_bar(
        ui,
        p,
        (ratio, &budget.alert_level, 5.0),
        txt,
        type_scale::CAPTION,
        &mut |ui| {
            label(ui, type_scale::CAPTION, p.text_tertiary, period_lbl);
        },
    );
}

pub fn render_budget_rules_card(ui: &mut Ui<'_>, p: &Palette, budget: &BudgetStatusDto) {
    if !budget.available || budget.rules.is_empty() {
        return;
    }
    let sub = format!(
        "今日已用 {} · 本月累计 {}",
        format_usd(budget.today_spent_usd),
        format_usd(budget.month_spent_usd)
    );
    card_box(ui, p, 12.0).show(|ui| {
        row_b(ui, 8.0).flex_wrap().show(|ui| {
            title_pair(ui, p, "预算规则与阈值", &sub);
            let st = budget_status(&budget.alert_level, 0.0);
            let txt = match st {
                Status::Error => "已超预算",
                Status::Warn => "接近阈值",
                _ => "预算正常",
            };
            status_pill(ui, p, st, txt);
        });
        hairline_h(ui, p);
        ui.column().w_fill().gap(10.0).show(|ui| {
            for rule in &budget.rules {
                let raw = if rule.limit_usd > 0.0 {
                    rule.spent_usd / rule.limit_usd
                } else {
                    rule.usage_percent / 100.0
                };
                let ratio = raw.clamp(0.0, 1.0) as f32;
                let scope = match rule.scope.as_str() {
                    "global" => "全局".into(),
                    "agent" => format!("Agent · {}", rule.target.as_deref().unwrap_or("全部")),
                    "provider" => format!("供应商 · {}", rule.target.as_deref().unwrap_or("全部")),
                    other => other.into(),
                };
                let period = match rule.period.as_str() {
                    "daily" | "day" => "每日",
                    "monthly" | "month" => "每月",
                    other => other,
                };
                let txt = format!(
                    "{} / {} ({:.0}%)",
                    format_usd(rule.spent_usd),
                    format_usd(rule.limit_usd),
                    rule.usage_percent
                );
                budget_bar(
                    ui,
                    p,
                    (ratio, &rule.alert_level, 6.0),
                    txt,
                    type_scale::SUB,
                    &mut |ui| {
                        row_m(ui, 6.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, &scope)
                                .font_weight(weight(500));
                            subtle_pill(ui, p, period);
                        });
                    },
                );
            }
        });
    });
}
