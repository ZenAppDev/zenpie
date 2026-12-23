use std::collections::BTreeMap;

use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;
use zenpie_api::{BudgetStatusDto, UsageBucketDto, UsageSummaryDto, UsageSummaryQuery};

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
    ContainerDynExt, c, c_alpha, filter_chip, hairline_h, label, mask_account, pointer_on_hover,
    state_layer_hover, status_color, status_pill, subtle_pill, surface_card, weight,
};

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

    pub const fn label(self) -> &'static str {
        match self {
            Self::Purpose => "按用途",
            Self::Agent => "按 Agent",
            Self::Model => "按模型",
            Self::Provider => "按供应商",
            Self::Route => "按路由",
            Self::Key => "按 API Key",
            Self::BillingMode => "按计费模式",
            Self::ContextPart => "按上下文构成",
            Self::Tool => "按工具",
        }
    }

    pub const fn filter_key(self) -> Option<&'static str> {
        match self {
            Self::Purpose => Some("purpose"),
            Self::Agent => Some("agent"),
            Self::Model => Some("model"),
            Self::Provider => Some("provider"),
            Self::Route => Some("route"),
            Self::Key => Some("key_id"),
            Self::BillingMode => Some("billing_mode"),
            Self::Tool => Some("tool"),
            Self::ContextPart => None,
        }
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

pub fn query_has_dimension_filters(query: &UsageSummaryQuery) -> bool {
    query.billing_mode.is_some()
        || query.purpose.is_some()
        || query.purpose_tag.is_some()
        || query.agent.is_some()
        || query.provider.is_some()
        || query.model.is_some()
        || query.route.is_some()
        || query.key_id.is_some()
        || query.session_id.is_some()
}

pub fn render_usage_filter_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    query: &UsageSummaryQuery,
    refreshing: bool,
    out: &mut AnalyticsInteraction,
) {
    let cur_range = active_range_key(query);
    let cur_billing = query.billing_mode.as_deref();

    surface_card(ui, p).px(14.0).py(10.0).gap(10.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "时间范围");
                    for &(key, text) in &RANGE_OPTIONS {
                        if filter_chip(ui, p, text, cur_range == key).clicked() && cur_range != key
                        {
                            out.range_changed = Some(key.to_string());
                        }
                    }
                });

                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "计费模式");
                    for &(key, text) in &BILLING_OPTIONS {
                        if filter_chip(ui, p, text, cur_billing == key).clicked()
                            && cur_billing != key
                        {
                            out.billing_mode_changed = Some(key.map(str::to_string));
                        }
                    }
                    if query_has_dimension_filters(query) && ui.button("清除筛选").ghost().clicked()
                    {
                        out.clear_query_filters = true;
                    }
                    if ui
                        .button("刷新")
                        .icon(IconName::Refresh)
                        .ghost()
                        .disabled(refreshing)
                        .clicked()
                    {
                        out.refresh_all = true;
                    }
                });
            });

        let mut scoped_pills: Vec<String> = Vec::new();
        if let Some(v) = &query.purpose {
            scoped_pills.push(format!("用途: {}", format_purpose_label(v)));
        }
        if let Some(v) = &query.agent {
            scoped_pills.push(format!(
                "Agent: {}",
                crate::agent_labels::resolve_agent_label(v)
            ));
        }
        if let Some(v) = &query.provider {
            scoped_pills.push(format!("供应商: {v}"));
        }
        if let Some(v) = &query.model {
            scoped_pills.push(format!("模型: {v}"));
        }
        if let Some(v) = &query.route {
            scoped_pills.push(format!("路由: {v}"));
        }
        if let Some(v) = &query.key_id {
            scoped_pills.push(format!("密钥: {v}"));
        }
        if !scoped_pills.is_empty() {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "当前筛选");
                    for pill in scoped_pills {
                        subtle_pill(ui, p, pill);
                    }
                });
        }
    });
}

fn bucket_total_tokens(b: &UsageBucketDto) -> u64 {
    b.input_tokens.saturating_add(b.output_tokens)
}

fn bucket_cost(b: &UsageBucketDto) -> f64 {
    if b.billed_cost_usd > 0.0 || b.list_cost_usd > 0.0 {
        b.billed_cost_usd
    } else {
        b.estimated_cost_usd
    }
}

fn format_dimension_entry_label(
    dim: BreakdownDimension,
    key: &str,
    bucket: &UsageBucketDto,
    hide_accounts: bool,
) -> String {
    if let Some(lbl) = bucket
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return if matches!(dim, BreakdownDimension::Key) {
            mask_account(lbl, hide_accounts)
        } else {
            lbl.to_string()
        };
    }
    match dim {
        BreakdownDimension::Purpose => format_purpose_label(key),
        BreakdownDimension::BillingMode => format_billing_mode_label(key).to_string(),
        BreakdownDimension::Agent => {
            let resolved = crate::agent_labels::resolve_agent_label(key);
            if resolved.is_empty() {
                if key == "direct" {
                    "直接调用".into()
                } else {
                    key.to_string()
                }
            } else {
                resolved
            }
        }
        BreakdownDimension::ContextPart => format_context_part_label(key),
        BreakdownDimension::Key => mask_account(key, hide_accounts),
        _ => key.to_string(),
    }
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
    let avail_w = usage_content_avail_w(ui.window_size().0, sidebar_pref_collapsed);
    let stacked = avail_w < 900.0;

    let render_trend = |ui: &mut Ui<'_>, metric: &mut TrendMetric| {
        surface_card(ui, p)
            .when(!stacked, |card| card.h_fill())
            .p(18.0)
            .gap(12.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.column().gap(2.0).show(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "用量趋势");
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!(
                                    "{}时间桶分布 · 悬停查看分桶明细",
                                    active_range_label(&summary.range)
                                ),
                            );
                        });
                        ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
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
                        let lbl = format_time_bucket_label(pt.bucket_start_ms, pt.bucket_secs);
                        match *metric {
                            TrendMetric::Tokens => {
                                let inp = pt.input_tokens as f64;
                                let out_tok = pt.output_tokens as f64;
                                let total = pt.input_tokens.saturating_add(pt.output_tokens);
                                TimeSeriesBar {
                                    label: lbl,
                                    value: inp,
                                    secondary_value: out_tok,
                                    formatted_value: format_token_count(total),
                                    detail: format!(
                                        "入 {} · 出 {} · {} 次",
                                        format_token_count(pt.input_tokens),
                                        format_token_count(pt.output_tokens),
                                        pt.requests
                                    ),
                                }
                            }
                            TrendMetric::Cost => {
                                let billed = pt.billed_cost_usd.max(0.0);
                                let sub_equiv = (pt.list_cost_usd - billed).max(0.0);
                                let fmt = if billed <= 0.0 && sub_equiv > 0.0 {
                                    format!("折算 {}", format_usd(pt.list_cost_usd))
                                } else {
                                    format_usd(billed)
                                };
                                TimeSeriesBar {
                                    label: lbl,
                                    value: billed,
                                    secondary_value: sub_equiv,
                                    formatted_value: fmt,
                                    detail: format!(
                                        "实付 {} · 标价 {} · {} 次",
                                        format_usd(billed),
                                        format_usd(pt.list_cost_usd),
                                        pt.requests
                                    ),
                                }
                            }
                            TrendMetric::Requests => TimeSeriesBar {
                                label: lbl,
                                value: pt.requests.saturating_sub(pt.error_requests) as f64,
                                secondary_value: pt.error_requests as f64,
                                formatted_value: format!("{} 次", pt.requests),
                                detail: if pt.error_requests > 0 {
                                    format!("异常 {} 次", pt.error_requests)
                                } else {
                                    format!(
                                        "{} Token",
                                        format_token_count(
                                            pt.input_tokens.saturating_add(pt.output_tokens)
                                        )
                                    )
                                },
                            },
                        }
                    })
                    .collect();

                let (primary_col, secondary_col, primary_lbl, secondary_lbl) = match *metric {
                    TrendMetric::Tokens => {
                        (p.accent, Some(chart_series_color(p, 1)), "输入", "输出")
                    }
                    TrendMetric::Cost => (
                        chart_series_color(p, 2),
                        Some(chart_series_color(p, 7)),
                        "实付 PAYG",
                        "订阅折算",
                    ),
                    TrendMetric::Requests => (p.accent, Some(p.error), "成功", "异常"),
                };
                let _ = render_time_series_bar_chart(
                    ui,
                    p,
                    "usage-timeseries",
                    &bars,
                    300.0,
                    primary_col,
                    secondary_col,
                );
                ui.row().w_fill().items_center().gap(14.0).show(|ui| {
                    ui.row().items_center().gap(5.0).show(|ui| {
                        ui.row().size(7.0, 7.0).rounded_full().bg(c(primary_col));
                        label(ui, type_scale::CAPTION, p.text_secondary, primary_lbl);
                    });
                    if let Some(sec) = secondary_col {
                        ui.row().items_center().gap(5.0).show(|ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(sec));
                            label(ui, type_scale::CAPTION, p.text_secondary, secondary_lbl);
                        });
                    }
                });
            });
    };

    let render_purpose = |ui: &mut Ui<'_>, out: &mut AnalyticsInteraction| {
        let mut entries: Vec<(&String, &UsageBucketDto)> = summary.by_purpose.iter().collect();
        entries.sort_by(|a, b| {
            bucket_total_tokens(b.1)
                .cmp(&bucket_total_tokens(a.1))
                .then_with(|| b.1.requests.cmp(&a.1.requests))
        });

        let rows: Vec<AttributionRow> = entries
            .into_iter()
            .take(8)
            .enumerate()
            .map(|(idx, (k, b))| {
                let toks = bucket_total_tokens(b);
                let cost = bucket_cost(b);
                let secondary = if cost > 0.0 {
                    format!("{} 次 · {}", b.requests, format_usd(cost))
                } else if toks > 0 {
                    format!("{} 次", b.requests)
                } else {
                    String::new()
                };
                let (val, formatted) = if toks > 0 {
                    (toks as f64, format_token_count(toks))
                } else {
                    (b.requests as f64, format!("{} 次", b.requests))
                };
                AttributionRow {
                    key: k.clone(),
                    label: format_purpose_label(k),
                    badge: (b.failed_requests > 0).then(|| format!("异常 {}", b.failed_requests)),
                    value: val,
                    formatted_value: formatted,
                    secondary_text: secondary,
                    color: Some(chart_series_color(p, idx)),
                }
            })
            .collect();

        surface_card(ui, p)
            .when(!stacked, |card| card.h_fill())
            .p(18.0)
            .gap(12.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.column().gap(2.0).show(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "用量用途");
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "按请求用途归因 · 点击可穿透到对应请求记录",
                            );
                        });
                        if !rows.is_empty() {
                            subtle_pill(ui, p, format!("{} 类用途", summary.by_purpose.len()));
                        }
                    });

                if let Some(clicked_key) = render_attribution_bar_rows(
                    ui,
                    p,
                    &rows,
                    selected_purpose,
                    "暂无用途归因统计，发起对话或工具调用后自动呈现",
                ) {
                    out.drilldown = Some(("purpose", clicked_key));
                }
            });
    };

    if stacked {
        ui.column().w_fill().gap(size::GRID_GAP).show(|ui| {
            render_trend(ui, trend_metric);
            render_purpose(ui, out);
        });
    } else {
        ui.grid_cols(12)
            .w_fill()
            .gap(size::GRID_GAP)
            .items_stretch()
            .show(|ui| {
                ui.column().col_span(7).w_fill().min_w(0.0).show(|ui| {
                    render_trend(ui, trend_metric);
                });
                ui.column().col_span(5).w_fill().min_w(0.0).show(|ui| {
                    render_purpose(ui, out);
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

    let is_tool_dim = matches!(*active_dim, BreakdownDimension::Tool);
    let mut expanded = ui.local("usage-breakdown-expanded", || false);
    let mut entries: Vec<(&String, &UsageBucketDto)> = map.iter().collect();
    if is_tool_dim {
        entries.sort_by(|a, b| {
            b.1.requests
                .cmp(&a.1.requests)
                .then_with(|| bucket_total_tokens(b.1).cmp(&bucket_total_tokens(a.1)))
        });
    } else {
        entries.sort_by(|a, b| {
            bucket_total_tokens(b.1)
                .cmp(&bucket_total_tokens(a.1))
                .then_with(|| bucket_cost(b.1).total_cmp(&bucket_cost(a.1)))
                .then_with(|| b.1.requests.cmp(&a.1.requests))
        });
    }

    let total_entries = entries.len();
    let total_tokens: u64 = entries.iter().map(|(_, b)| bucket_total_tokens(b)).sum();
    let total_reqs: u64 = entries.iter().map(|(_, b)| b.requests).sum();
    let use_tokens = !is_tool_dim && total_tokens > 0;
    let max_val: f64 = entries
        .iter()
        .map(|(_, b)| {
            if use_tokens {
                bucket_total_tokens(b) as f64
            } else {
                b.requests as f64
            }
        })
        .fold(0.0f64, f64::max)
        .max(1.0);
    let hover_bg = state_layer_hover(p, false);
    let track_col = c(p.surface_container_high);
    let can_drill = active_dim.filter_key().is_some();

    surface_card(ui, p).p(18.0).gap(12.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                ui.column().gap(2.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "多维用量拆解");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        if can_drill {
                            "支持 9 维归因切换 · 点击任意行筛选对应请求记录"
                        } else {
                            "按上下文分区统计累计输入 Token 分布"
                        },
                    );
                });
                if !entries.is_empty() {
                    subtle_pill(ui, p, format!("共 {} 项", entries.len()));
                }
            });

        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(6.0)
            .show(|ui| {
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

        ui.row()
            .w_fill()
            .px(10.0)
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| {
                ui.row().w_fill().min_w(140.0).show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, active_dim.label());
                });
                ui.row().items_center().gap(14.0).show(|ui| {
                    ui.row().w(68.0).justify_end().show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "请求");
                    });
                    ui.row().w(84.0).justify_end().show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "Token");
                    });
                    ui.row().w(96.0).justify_end().show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "实付 / 标价");
                    });
                    ui.row().w(66.0).justify_end().show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "均耗时");
                    });
                });
            });

        let display_limit = if expanded { total_entries } else { 12 };
        ui.column().w_fill().gap(2.0).show(|ui| {
            for (idx, (key, b)) in entries.into_iter().take(display_limit).enumerate() {
                let row_label = format_dimension_entry_label(*active_dim, key, b, hide_accounts);
                let toks = bucket_total_tokens(b);
                let val = if use_tokens {
                    toks as f64
                } else {
                    b.requests as f64
                };
                let denom = if use_tokens {
                    total_tokens as f64
                } else {
                    total_reqs.max(1) as f64
                };
                let pct = (val / denom * 100.0).clamp(0.0, 100.0);
                let fill_ratio = (val / max_val).clamp(0.0, 1.0) as f32;
                let dot_hex = chart_series_color(p, idx);
                let billed = bucket_cost(b);
                let (cost_str, cost_fg) = if billed > 0.0 && b.list_cost_usd > billed + 1e-6 {
                    (
                        format!("{} / {}", format_usd(billed), format_usd(b.list_cost_usd)),
                        p.text_secondary,
                    )
                } else if billed > 0.0 {
                    (format_usd(billed), p.text_secondary)
                } else if b.list_cost_usd > 0.0 {
                    (
                        format!("$0 / {}", format_usd(b.list_cost_usd)),
                        p.text_secondary,
                    )
                } else if b.unpriced_requests > 0 {
                    ("未计价".into(), p.warn)
                } else {
                    ("—".into(), p.text_secondary)
                };
                let avg_lat = if b.requests > 0 && b.latency_ms_sum > 0 {
                    format_duration_ms(b.latency_ms_sum / b.requests)
                } else {
                    "—".into()
                };

                let (_, resp) = ui
                    .column()
                    .w_fill()
                    .px(10.0)
                    .py(8.0)
                    .gap(5.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .when(can_drill, |col| col.hover(|s| s.bg(hover_bg)))
                    .show_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .show(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(140.0)
                                    .items_center()
                                    .gap(8.0)
                                    .show(|ui| {
                                        ui.row().size(7.0, 7.0).rounded_full().bg(c(dot_hex));
                                        label(ui, type_scale::SUB, p.text_primary, &row_label)
                                            .font_weight(weight(500))
                                            .truncate();
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            format!("{pct:.1}%"),
                                        )
                                        .tabular_nums(true);
                                    });

                                ui.row().items_center().gap(14.0).show(|ui| {
                                    ui.row().w(68.0).justify_end().show(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            b.requests.to_string(),
                                        )
                                        .tabular_nums(true);
                                    });
                                    ui.row().w(84.0).justify_end().show(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            if toks > 0 {
                                                format_token_count(toks)
                                            } else {
                                                "—".into()
                                            },
                                        )
                                        .font_weight(weight(500))
                                        .tabular_nums(true);
                                    });
                                    ui.row().w(96.0).justify_end().show(|ui| {
                                        label(ui, type_scale::CAPTION, cost_fg, &cost_str)
                                            .tabular_nums(true)
                                            .truncate();
                                    });
                                    ui.row().w(66.0).justify_end().show(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_tertiary, &avg_lat)
                                            .mono()
                                            .tabular_nums(true);
                                    });
                                });
                            });

                        ui.row().w_fill().h(4.0).show(|ui| {
                            let fill_col = c_alpha(dot_hex, 0.85);
                            ui.canvas(Sizing::FILL, Sizing::FILL)
                                .pointer_events_none()
                                .paint(move |painter| {
                                    let (w, h) = painter.size();
                                    if w <= 1.0 || h <= 1.0 {
                                        return;
                                    }
                                    let r = h * 0.5;
                                    painter.rounded(Rect::new(0.0, 0.0, w, h), r, track_col);
                                    if fill_ratio > 0.0 {
                                        let fw = (w * fill_ratio).max(h).min(w);
                                        painter.rounded(Rect::new(0.0, 0.0, fw, h), r, fill_col);
                                    }
                                });
                        });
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
            let toggle_lbl = if expanded {
                "收起多余项".to_string()
            } else {
                format!("展开全部 {total_entries} 项（已显示前 12 项）")
            };
            ui.row().w_fill().justify_center().pt(4.0).show(|ui| {
                if ui.button(toggle_lbl).ghost().clicked() {
                    expanded = !expanded;
                    ui.local_mut(
                        "usage-breakdown-expanded",
                        || false,
                        |slot| {
                            *slot = expanded;
                        },
                    );
                }
            });
        }
    });
}

fn budget_alert_status(level: &str, ratio: f32) -> Status {
    match level.trim().to_ascii_lowercase().as_str() {
        "exceeded" | "critical" | "error" => Status::Error,
        "warn" | "warning" => Status::Warn,
        _ if ratio >= 1.0 => Status::Error,
        _ if ratio >= 0.8 => Status::Warn,
        _ => Status::Ok,
    }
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
    let st = budget_alert_status(&budget.alert_level, ratio);
    let fill_col = c(status_color(p, st));
    let track_col = c(p.surface_container_high);

    ui.column().w_fill().gap(4.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(6.0)
            .show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, period_lbl);
                label(
                    ui,
                    type_scale::CAPTION,
                    status_color(p, st),
                    format!("{} / {}", format_usd(spent), format_usd(limit)),
                )
                .tabular_nums(true);
            });
        ui.row().w_fill().h(5.0).show(|ui| {
            ui.canvas(Sizing::FILL, Sizing::FILL)
                .pointer_events_none()
                .paint(move |painter| {
                    let (w, h) = painter.size();
                    if w <= 1.0 || h <= 1.0 {
                        return;
                    }
                    let r = h * 0.5;
                    painter.rounded(Rect::new(0.0, 0.0, w, h), r, track_col);
                    let fw = (w * ratio).min(w);
                    if fw > 0.5 {
                        painter.rounded(Rect::new(0.0, 0.0, fw.max(h), h), r, fill_col);
                    }
                });
        });
    });
}

pub fn render_budget_rules_card(ui: &mut Ui<'_>, p: &Palette, budget: &BudgetStatusDto) {
    if !budget.available || budget.rules.is_empty() {
        return;
    }
    let track_col = c(p.surface_container_high);

    surface_card(ui, p).p(18.0).gap(12.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                ui.column().gap(2.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "预算规则与阈值");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!(
                            "今日已用 {} · 本月累计 {}",
                            format_usd(budget.today_spent_usd),
                            format_usd(budget.month_spent_usd)
                        ),
                    )
                    .tabular_nums(true);
                });
                let st = budget_alert_status(&budget.alert_level, 0.0);
                status_pill(
                    ui,
                    p,
                    st,
                    match st {
                        Status::Error => "已超预算",
                        Status::Warn => "接近阈值",
                        _ => "预算正常",
                    },
                );
            });

        hairline_h(ui, p);

        ui.column().w_fill().gap(10.0).show(|ui| {
            for rule in &budget.rules {
                let ratio = if rule.limit_usd > 0.0 {
                    (rule.spent_usd / rule.limit_usd).clamp(0.0, 1.0) as f32
                } else {
                    (rule.usage_percent / 100.0).clamp(0.0, 1.0) as f32
                };
                let st = budget_alert_status(&rule.alert_level, ratio);
                let fill_col = c(status_color(p, st));
                let scope_lbl = match rule.scope.as_str() {
                    "global" => "全局".into(),
                    "agent" => format!("Agent · {}", rule.target.as_deref().unwrap_or("全部")),
                    "provider" => format!("供应商 · {}", rule.target.as_deref().unwrap_or("全部")),
                    other => other.to_string(),
                };
                let period_lbl = match rule.period.as_str() {
                    "daily" | "day" => "每日",
                    "monthly" | "month" => "每月",
                    other => other,
                };

                ui.column().w_fill().gap(5.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            ui.row().items_center().gap(6.0).show(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &scope_lbl)
                                    .font_weight(weight(500));
                                subtle_pill(ui, p, period_lbl);
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                status_color(p, st),
                                format!(
                                    "{} / {} ({:.0}%)",
                                    format_usd(rule.spent_usd),
                                    format_usd(rule.limit_usd),
                                    rule.usage_percent
                                ),
                            )
                            .tabular_nums(true);
                        });
                    ui.row().w_fill().h(6.0).show(|ui| {
                        ui.canvas(Sizing::FILL, Sizing::FILL)
                            .pointer_events_none()
                            .paint(move |painter| {
                                let (w, h) = painter.size();
                                if w <= 1.0 || h <= 1.0 {
                                    return;
                                }
                                let r = h * 0.5;
                                painter.rounded(Rect::new(0.0, 0.0, w, h), r, track_col);
                                let fw = (w * ratio).min(w);
                                if fw > 0.5 {
                                    painter.rounded(Rect::new(0.0, 0.0, fw.max(h), h), r, fill_col);
                                }
                            });
                    });
                });
            }
        });
    });
}
