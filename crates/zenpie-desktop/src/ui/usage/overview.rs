pub mod analytics;
pub mod quota_cards;

use super::{UsageTelemetrySummary, format_duration_ms, format_token_count, format_usd};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, empty_state_card, hairline_h, label, padded_page,
    page_header_bar_with_title_slot, scroll_column, segmented_control, status_pill, subtle_pill,
    surface_card,
};
use crate::ui::key_sheet::PoolKeyModalState;
use crate::ui::state::format_synced_ago;
use analytics::{
    AnalyticsInteraction, BreakdownDimension, TrendMetric, active_range_key, active_range_label,
    render_analytics_trend_card, render_budget_inline_bar, render_budget_rules_card,
    render_usage_breakdown_card, render_usage_filter_bar,
};
use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;
use desktop_model::pages::Status;
use desktop_model::session::{Command, WorkspaceTarget};
use desktop_model::shell::{PageId, PluginCategory, PluginSection};
use desktop_model::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use quota_cards::{QuotaSectionCtx, render_provider_quota_section};

pub const KPI_METRIC_SCALE: (f32, u16, f32) = (18.0, 600, 24.0);

pub fn usage_content_avail_w(viewport_w: f32, sidebar_pref_collapsed: bool) -> f32 {
    let sidebar_w = if sidebar_pref_collapsed || sidebar_collapsed(viewport_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1 - 24.0)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(320.0)
}

pub fn compute_usage_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let mut cols = grid_columns(viewport_w);
    let avail = usage_content_avail_w(viewport_w, sidebar_pref_collapsed);
    while cols > 1
        && ((avail - size::GRID_GAP * (cols as f32 - 1.0)) / cols as f32).floor() < size::MIN_CARD_W
    {
        cols -= 1;
    }
    cols.max(1) as u32
}

pub fn compute_kpi_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    if usage_content_avail_w(viewport_w, sidebar_pref_collapsed) >= 860.0 {
        4
    } else {
        2
    }
}

pub enum QuotaSetupAction {
    OpenPoolDialog {
        title: String,
        plugin_id: String,
        pool: String,
    },
    GotoProvider(String),
    SwitchRemoteProvider {
        node_id: String,
        provider_id: String,
    },
}

pub enum QuotaDisplayAction {
    Move {
        all_keys: Vec<String>,
        key: String,
        delta: isize,
    },
    ToggleHide {
        node_id: Option<String>,
        plugin_id: String,
        provider_id: String,
    },
    Reset,
}

#[derive(Default)]
pub struct UsageOverviewActions {
    pub nav_target: Option<PageId>,
    pub open_usage_marketplace: bool,
    pub ensure_quotas_fresh: bool,
    pub refresh_quotas: bool,
    pub refresh_single_quota: Option<(Option<String>, String, String)>,
    pub quota_setup_action: Option<QuotaSetupAction>,
    pub quota_display_action: Option<QuotaDisplayAction>,
    pub set_manage_quota_mode: Option<bool>,
    pub switch_tab: Option<usize>,
}

pub fn kpi_metric_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl std::fmt::Display,
) -> cpui::Element<'u, 'a, cpui::Text> {
    label(ui, KPI_METRIC_SCALE, color, text).tabular_nums(true)
}

pub struct KpiNotePart {
    pub text: String,
}

impl KpiNotePart {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

#[inline(always)]
pub fn render_kpi_strip_cell(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    with_divider: bool,
    title: &str,
    note_parts: &[KpiNotePart],
    metric: impl FnOnce(&mut Ui<'_>),
) {
    let mut metric = Some(metric);
    render_kpi_strip_cell_dyn(ui, p, idx, with_divider, title, note_parts, &mut |ui| {
        if let Some(f) = metric.take() {
            f(ui);
        }
    });
}

#[inline(never)]
fn render_kpi_strip_cell_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    with_divider: bool,
    title: &str,
    note_parts: &[KpiNotePart],
    metric: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.key(("usage-kpi-card", idx), |ui| {
        ui.row().w_fill().h_fill().items_stretch().show(|ui| {
            if with_divider {
                ui.column()
                    .w(1.0)
                    .h_fill()
                    .my(14.0)
                    .bg(c(p.outline_variant()));
            }
            ui.column()
                .w_fill()
                .min_w(0.0)
                .px(18.0)
                .py(15.0)
                .gap(6.0)
                .justify_between()
                .show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(6.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, title).truncate();
                        ui.flow()
                            .w_fill()
                            .min_h(26.0)
                            .items_center()
                            .gap(6.0)
                            .show(|ui| metric(ui));
                    });
                    ui.flow()
                        .w_fill()
                        .min_w(0.0)
                        .min_h(18.0)
                        .items_center()
                        .gap_x(10.0)
                        .gap_y(2.0)
                        .show(|ui| {
                            for part in note_parts {
                                label(ui, type_scale::CAPTION, p.text_secondary, &part.text)
                                    .tabular_nums(true)
                                    .truncate();
                            }
                        });
                });
        });
    });
}

pub struct TokenComposition {
    pub plain_input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    pub plain_output: u64,
}

impl TokenComposition {
    pub fn from_summary(tel: &UsageTelemetrySummary) -> Self {
        let cache_read = tel.cache_read_tokens.min(tel.input_tokens);
        let rem_in = tel.input_tokens.saturating_sub(cache_read);
        let cache_write = tel
            .cache_write_tokens
            .max(tel.cache_write_1h_tokens)
            .min(rem_in);
        let reasoning = tel.reasoning_tokens.min(tel.output_tokens);
        Self {
            plain_input: rem_in.saturating_sub(cache_write),
            cache_read,
            cache_write,
            reasoning,
            plain_output: tel.output_tokens.saturating_sub(reasoning),
        }
    }
    pub fn total(&self) -> u64 {
        self.plain_input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.reasoning)
            .saturating_add(self.plain_output)
    }
}

pub fn render_usage_composition_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    tel: &UsageTelemetrySummary,
    avg_thinking_ms: Option<u64>,
    fill_height: bool,
) {
    let comp = TokenComposition::from_summary(tel);
    let total = comp.total();
    let segments = [
        (p.info, "非缓存输入", comp.plain_input),
        (p.ok, "缓存读取", comp.cache_read),
        (
            crate::ui::charts::chart_series_color(p, 5),
            "缓存写入",
            comp.cache_write,
        ),
        (p.accent_text(), "思考", comp.reasoning),
        (p.warn, "输出", comp.plain_output),
    ];
    let share = |v: u64| {
        if total == 0 {
            0.0
        } else {
            (v as f64 / total as f64 * 100.0) as f32
        }
    };
    surface_card(ui, p)
        .w_fill()
        .when(fill_height, |c| c.h_fill())
        .p(18.0)
        .gap(12.0)
        .justify_between()
        .show(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(10.0)
                .show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "Token 组成与思考");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!("累计 {} Token", format_token_count(total)),
                    )
                    .tabular_nums(true);
                });
            if !tel.has_token_data || total == 0 {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "等待模型调用上报用量后，这里会按输入、缓存、思考与输出拆分 Token 组成。",
                )
                .w_fill();
                return;
            }
            let track = c(p.surface_container_high());
            let bars: Vec<(u32, f32)> = segments
                .iter()
                .map(|(col, _, v)| (*col, share(*v) / 100.0))
                .collect();
            ui.canvas(Sizing::FILL, 10.0).paint(move |painter| {
                let (w, h) = painter.size();
                let rad = h * 0.5;
                painter.rounded(Rect::new(0.0, 0.0, w, h), rad, track);
                let mut x = 0.0_f32;
                for (col, frac) in &bars {
                    let sw = (w * frac).clamp(0.0, (w - x).max(0.0));
                    if sw > 0.5 {
                        painter.rounded(Rect::new(x, 0.0, sw, h), rad, c(*col));
                        x += sw;
                    }
                }
            });
            ui.flow()
                .w_fill()
                .items_center()
                .gap_x(20.0)
                .gap_y(6.0)
                .show(|ui| {
                    for (color, name, value) in segments {
                        ui.row().items_center().gap(6.0).show(|ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(color));
                            label(ui, type_scale::CAPTION, p.text_secondary, name);
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_primary,
                                format_token_count(value),
                            )
                            .mono()
                            .tabular_nums(true);
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary(),
                                format!("{:.1}%", share(value)),
                            )
                            .mono()
                            .tabular_nums(true);
                        });
                    }
                });
            hairline_h(ui, p);
            let fmt_ms = |v: Option<u64>| v.map_or_else(|| "—".into(), format_duration_ms);
            let tiles = [
                ("平均思考耗时", fmt_ms(avg_thinking_ms), p.accent_text()),
                ("平均首字延迟", fmt_ms(tel.avg_ttft_ms), p.text_primary),
                ("平均总耗时", fmt_ms(tel.avg_latency_ms), p.text_primary),
                (
                    "输出速度",
                    tel.output_tokens_per_sec
                        .map_or_else(|| "—".into(), |v| format!("{v:.1} tok/s")),
                    p.text_primary,
                ),
            ];
            ui.row()
                .w_fill()
                .flex_wrap()
                .gap_x(28.0)
                .gap_y(10.0)
                .show(|ui| {
                    for (name, value, color) in tiles {
                        ui.column().min_w(104.0).gap(2.0).show(|ui| {
                            label(ui, type_scale::CAPTION, p.text_tertiary(), name);
                            label(ui, type_scale::GROUP, color, value)
                                .mono()
                                .tabular_nums(true);
                        });
                    }
                });
        });
}

impl ShellView {
    pub(super) fn live_usage_overview_page(&mut self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let sidebar_pref_collapsed = self.sidebar_collapsed;
        let mut manage_quota_mode = ui.local("usage-quota-manage-mode", || false);
        let mut trend_metric = ui.local("usage-trend-metric", TrendMetric::default);
        let mut breakdown_dim = ui.local("usage-breakdown-dim", BreakdownDimension::default);
        let mut auto_quota_requested = ui.local("usage-quotas-auto-requested", || false);
        let now_secs = desktop_model::util::now_unix_secs();
        let usage_unavailable = live.usage.is_plugin_unavailable();
        let mut usage_tab = ui.local("usage-active-tab", || usize::from(usage_unavailable));
        let active_summary = live.usage.summary.as_ref().filter(|s| s.available);
        let tel = active_summary
            .map(UsageTelemetrySummary::from_plugin_summary)
            .unwrap_or_else(|| UsageTelemetrySummary::from_traces(&live.traces));
        let budget = live.usage.budget.as_ref().filter(|b| b.available);
        let active_query = live.usage.query.clone();
        let range_lbl = active_range_label(active_range_key(&active_query));
        let show_analytics = active_summary.is_some();

        let subtitle = if usage_unavailable {
            "查看各供应商实时套餐额度与账户余额；启用用量插件后可统计历史消耗".into()
        } else {
            live.usage_last_refreshed.map_or_else(
                || "实时统计模型用量归因、缓存效率、费用估算与各供应商剩余额度".into(),
                |ts| {
                    format!(
                        "模型用量归因、缓存效率、费用估算与供应商额度 · {}",
                        format_synced_ago(Some(ts))
                    )
                },
            )
        };

        let req_count = if show_analytics {
            tel.total_requests
        } else {
            tel.today_requests
        };
        let error_rate = (req_count > 0 && tel.error_requests > 0)
            .then(|| tel.error_requests as f64 / req_count as f64 * 100.0);
        let mut req_notes = Vec::new();
        if let Some(tps) = tel.output_tokens_per_sec {
            req_notes.push(KpiNotePart::new(format!("{tps:.1} tok/s")));
        }
        if let Some(p95) = tel.p95_latency_ms {
            req_notes.push(KpiNotePart::new(format!("P95 {}", format_duration_ms(p95))));
        } else if let Some(ttft) = tel.avg_ttft_ms {
            req_notes.push(KpiNotePart::new(format!(
                "首字 {}",
                format_duration_ms(ttft)
            )));
        }
        if req_notes.is_empty() {
            req_notes.push(KpiNotePart::new(format!("对话 {}", tel.inference_requests)));
            if tel.mcp_requests > 0 {
                req_notes.push(KpiNotePart::new(format!("MCPs {}", tel.mcp_requests)));
            }
        }

        let token_headline = if tel.has_token_data {
            format_token_count(tel.total_tokens())
        } else {
            "0".into()
        };
        let mut token_notes = Vec::new();
        if tel.has_token_data {
            token_notes.push(KpiNotePart::new(format!(
                "入 {}",
                format_token_count(tel.input_tokens)
            )));
            token_notes.push(KpiNotePart::new(format!(
                "出 {}",
                format_token_count(tel.output_tokens)
            )));
            if tel.cache_read_tokens > 0 {
                token_notes.push(KpiNotePart::new(format!(
                    "缓存读 {}",
                    format_token_count(tel.cache_read_tokens)
                )));
            }
            if tel.cache_write_tokens > 0 || tel.cache_write_1h_tokens > 0 {
                token_notes.push(KpiNotePart::new(if tel.cache_write_1h_tokens > 0 {
                    format!(
                        "写 {}/1h {}",
                        format_token_count(tel.cache_write_tokens),
                        format_token_count(tel.cache_write_1h_tokens)
                    )
                } else {
                    format!("缓存写 {}", format_token_count(tel.cache_write_tokens))
                }));
            }
            if tel.reasoning_tokens > 0 {
                token_notes.push(KpiNotePart::new(format!(
                    "推理 {}",
                    format_token_count(tel.reasoning_tokens)
                )));
            }
        } else {
            token_notes.push(KpiNotePart::new("等待模型调用上报用量"));
        }

        let (cache_val, cache_fg) = match tel.cache_hit_rate_pct {
            Some(r) if r >= 50.0 => (format!("{r:.1}%"), p.ok),
            Some(r) if r > 0.0 => (format!("{r:.1}%"), p.accent_text()),
            Some(r) => (format!("{r:.1}%"), p.text_primary),
            None => ("—".into(), p.text_primary),
        };
        let cache_notes = if tel.has_cache_data {
            vec![
                KpiNotePart::new(format!(
                    "读取 {}",
                    format_token_count(tel.cache_read_tokens)
                )),
                KpiNotePart::new(format!(
                    "写入 {}",
                    format_token_count(tel.cache_write_tokens)
                )),
            ]
        } else {
            vec![KpiNotePart::new(if tel.has_token_data {
                "暂无供应商上报缓存统计"
            } else {
                "支持提示词缓存命中统计"
            })]
        };

        let has_sub = active_summary.is_some_and(|s| {
            s.by_billing_mode
                .get("subscription")
                .is_some_and(|b| b.requests > 0)
        });
        let has_cost = tel.billed_cost_usd > 0.0 || tel.list_cost_usd > 0.0;
        let has_unpriced = tel.unpriced_requests > 0;
        let cost_val = if tel.billed_cost_usd > 0.0 || has_cost && !has_sub {
            format_usd(tel.billed_cost_usd)
        } else if has_sub && tel.list_cost_usd > 0.0 {
            "$0.00".into()
        } else if has_unpriced {
            "未计价".into()
        } else {
            "$0.00".into()
        };
        let mut cost_notes = Vec::new();
        if has_sub && tel.billed_cost_usd <= 0.0 && tel.list_cost_usd > 0.0 {
            cost_notes.push(KpiNotePart::new(format!(
                "标价折算 {} · 已含在套餐内",
                format_usd(tel.list_cost_usd)
            )));
        } else if tel.list_cost_usd > tel.billed_cost_usd + 1e-6 {
            cost_notes.push(KpiNotePart::new(format!(
                "标价折算 {}",
                format_usd(tel.list_cost_usd)
            )));
        } else if has_cost {
            cost_notes.push(KpiNotePart::new(format!("{range_lbl}实付估算")));
        } else if !has_unpriced {
            cost_notes.push(KpiNotePart::new("按量 / 订阅费用估算"));
        }
        if has_unpriced {
            cost_notes.push(KpiNotePart::new(format!(
                "{} 次未计价",
                tel.unpriced_requests
            )));
        }

        let kpi_cols = compute_kpi_grid_cols(ui.window_size().0, sidebar_pref_collapsed);
        let analytics_stacked =
            usage_content_avail_w(ui.window_size().0, sidebar_pref_collapsed) < 900.0;
        let mut actions = UsageOverviewActions::default();
        let mut analytics_out = AnalyticsInteraction::default();

        if live.provider_quotas.is_some() {
            auto_quota_requested = false;
        } else if !live.provider_quotas_loading && !auto_quota_requested {
            auto_quota_requested = true;
            actions.ensure_quotas_fresh = true;
        }

        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar_with_title_slot(
                ui,
                &p,
                "用量与额度",
                Some(&subtitle),
                |ui| {
                    if let Some(next_tab) =
                        segmented_control(ui, &p, &["用量统计", "供应商额度"], usage_tab)
                    {
                        usage_tab = next_tab;
                    }
                },
                |ui| {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        if ui
                            .button("刷新额度")
                            .icon(IconName::Refresh)
                            .ghost()
                            .icon_only()
                            .tooltip(if live.provider_quotas_loading {
                                "正在刷新全部供应商额度…"
                            } else {
                                "刷新全部供应商额度"
                            })
                            .disabled(live.provider_quotas_loading)
                            .clicked()
                        {
                            actions.refresh_quotas = true;
                        }
                        if ui.button("查看请求记录").ghost().clicked() {
                            actions.nav_target = Some(PageId::Requests);
                        }
                    });
                },
            );

            scroll_column(ui).gap(16.0).show(|ui| {
                if usage_tab == 1 {
                    render_provider_quota_section(
                        ui,
                        &p,
                        live,
                        QuotaSectionCtx {
                            sidebar_pref_collapsed,
                            hide_accounts,
                            manage_mode: manage_quota_mode,
                            now_secs,
                        },
                        &mut actions,
                    );
                } else if usage_unavailable {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::FileText,
                        "未启用「用量记录与上下文分析」插件",
                        "安装并启用该插件后，即可自动记录请求历史、Token 消耗、缓存命中率与费用估算。",
                        |ui| {
                            ui.row().items_center().flex_wrap().gap(10.0).show(|ui| {
                                if ui.button("前往插件市场安装").primary().clicked() {
                                    actions.open_usage_marketplace = true;
                                }
                                if ui.button("查看供应商额度").outline().clicked() {
                                    actions.switch_tab = Some(1);
                                }
                            });
                        },
                    );
                } else {
                    if show_analytics {
                        render_usage_filter_bar(
                            ui,
                            &p,
                            &active_query,
                            live.provider_quotas_loading,
                            &mut analytics_out,
                        );
                    }
                    surface_card(ui, &p).show(|ui| {
                        ui.grid_cols(kpi_cols).w_fill().items_stretch().show(|ui| {
                            let sep = |i: usize| i > 0 && (kpi_cols == 4 || i % 2 == 1);
                            render_kpi_strip_cell(
                                ui,
                                &p,
                                0,
                                sep(0),
                                &format!("总请求 · {range_lbl}"),
                                &req_notes,
                                |ui| {
                                    kpi_metric_text(ui, p.text_primary, req_count);
                                    if let Some(pct) = error_rate {
                                        status_pill(ui, &p, Status::Warn, format!("异常 {pct:.1}%"));
                                    }
                                },
                            );
                            render_kpi_strip_cell(
                                ui,
                                &p,
                                1,
                                sep(1),
                                "Token 总量",
                                &token_notes,
                                |ui| {
                                    kpi_metric_text(ui, p.text_primary, &token_headline);
                                },
                            );
                            render_kpi_strip_cell(
                                ui,
                                &p,
                                2,
                                sep(2),
                                "缓存命中率",
                                &cache_notes,
                                |ui| {
                                    kpi_metric_text(ui, cache_fg, &cache_val);
                                    if tel.cache_saved_usd > 0.005 {
                                        status_pill(
                                            ui,
                                            &p,
                                            Status::Ok,
                                            format!("省 {}", format_usd(tel.cache_saved_usd)),
                                        );
                                    }
                                },
                            );
                            render_kpi_strip_cell(
                                ui,
                                &p,
                                3,
                                sep(3),
                                "费用估算",
                                &cost_notes,
                                |ui| {
                                    ui.column().w_fill().gap(6.0).show(|ui| {
                                        ui.row().items_center().gap(6.0).show(|ui| {
                                            kpi_metric_text(ui, p.text_primary, &cost_val);
                                            if has_sub {
                                                subtle_pill(
                                                    ui,
                                                    &p,
                                                    if tel.billed_cost_usd > 0.0 {
                                                        "含订阅"
                                                    } else {
                                                        "订阅"
                                                    },
                                                );
                                            }
                                        });
                                        if let Some(b) = budget {
                                            render_budget_inline_bar(ui, &p, b);
                                        }
                                    });
                                },
                            );
                        });
                    });
                    if let Some(sum) = active_summary {
                        if analytics_stacked {
                            ui.column().w_fill().gap(size::GRID_GAP).show(|ui| {
                                render_analytics_trend_card(ui, &p, sum, true, &mut trend_metric);
                                render_usage_composition_card(
                                    ui,
                                    &p,
                                    &tel,
                                    tel.avg_thinking_ms,
                                    false,
                                );
                            });
                        } else {
                            ui.grid_cols(12)
                                .w_fill()
                                .gap(size::GRID_GAP)
                                .items_stretch()
                                .show(|ui| {
                                    ui.column().col_span(7).w_fill().min_w(0.0).show(|ui| {
                                        render_analytics_trend_card(
                                            ui,
                                            &p,
                                            sum,
                                            false,
                                            &mut trend_metric,
                                        );
                                    });
                                    ui.column().col_span(5).w_fill().min_w(0.0).show(|ui| {
                                        render_usage_composition_card(
                                            ui,
                                            &p,
                                            &tel,
                                            tel.avg_thinking_ms,
                                            true,
                                        );
                                    });
                                });
                        }
                        render_usage_breakdown_card(
                            ui,
                            &p,
                            sum,
                            &mut breakdown_dim,
                            hide_accounts,
                            &mut analytics_out,
                        );
                    } else if tel.has_token_data {
                        render_usage_composition_card(ui, &p, &tel, tel.avg_thinking_ms, false);
                    }
                    if let Some(b) = budget {
                        render_budget_rules_card(ui, &p, b);
                    }
                }
            });
        });

        if let Some(next_tab) = actions.switch_tab {
            usage_tab = next_tab;
        }
        ui.local_mut("usage-active-tab", || 0usize, |s| *s = usage_tab);
        ui.local_mut(
            "usage-quotas-auto-requested",
            || false,
            |s| *s = auto_quota_requested,
        );
        ui.local_mut("usage-trend-metric", TrendMetric::default, |s| {
            *s = trend_metric
        });
        ui.local_mut("usage-breakdown-dim", BreakdownDimension::default, |s| {
            *s = breakdown_dim
        });

        let mut query_dirty = false;
        if let Some(r) = analytics_out.range_changed
            && let Some(live) = &mut self.live
        {
            live.usage.query.range = Some(r);
            query_dirty = true;
        }
        if let Some(bm) = analytics_out.billing_mode_changed
            && let Some(live) = &mut self.live
        {
            live.usage.query.billing_mode = bm;
            query_dirty = true;
        }
        if analytics_out.clear_query_filters
            && let Some(live) = &mut self.live
        {
            live.usage.query = zenpie_api::UsageSummaryQuery {
                range: live.usage.query.range.clone(),
                ..Default::default()
            };
            query_dirty = true;
        }
        if (query_dirty || analytics_out.refresh_all)
            && let Some(live) = &mut self.live
        {
            let mut q = live.usage.query.clone();
            if q.range.is_none() {
                q.range = Some("today".into());
            }
            let _ = live.tx.send(Command::LoadUsageSummary(q));
            let _ = live.tx.send(Command::LoadUsageBudget {
                tz_offset_mins: None,
            });
        }
        if analytics_out.refresh_all {
            actions.refresh_quotas = true;
        }
        if let Some((dim, key)) = analytics_out.drilldown {
            if let Some(live) = &mut self.live {
                live.usage.apply_dimension_drilldown(dim, &key);
                let _ = live.tx.send(Command::LoadUsageTraces(
                    live.usage.requests_filter.to_traces_query(),
                ));
            }
            self.requests_filter = 0;
            actions.nav_target = Some(PageId::Requests);
        }
        if actions.ensure_quotas_fresh
            && let Some(live) = &mut self.live
        {
            live.provider_quotas_loading = true;
            let _ = live.tx.send(Command::EnsureProviderQuotasFresh);
        }
        if actions.refresh_quotas
            && let Some(live) = &mut self.live
        {
            live.provider_quotas_loading = true;
            let _ = live.tx.send(Command::RefreshProviderQuotas);
        }
        if let Some((node_id, plugin_id, provider_id)) = actions.refresh_single_quota
            && let Some(live) = &mut self.live
        {
            live.provider_quotas_refreshing.insert((
                node_id.clone(),
                plugin_id.clone(),
                provider_id.clone(),
            ));
            let _ = live.tx.send(Command::RefreshProviderQuota {
                node_id,
                plugin_id,
                provider_id,
            });
        }
        if let Some(act) = actions.quota_setup_action {
            match act {
                QuotaSetupAction::OpenPoolDialog {
                    title,
                    plugin_id,
                    pool,
                } => {
                    let desc = format!(
                        "密钥将安全写入本地加密池 `{plugin_id}/{pool}`，仅用于查询套餐用量与账户余额。"
                    );
                    self.quota_key_modal = Some(
                        PoolKeyModalState::new_add(plugin_id, pool, title)
                            .with_description(desc)
                            .with_secret_placeholder("粘贴管理密钥（API Key / Token）"),
                    );
                }
                QuotaSetupAction::GotoProvider(pid) => {
                    self.pending_remote_provider = None;
                    if pid.starts_with("peer::") {
                        self.models_ui.focus_provider_group(pid);
                    } else {
                        self.models_ui.focus_provider_for_key_setup(pid);
                    }
                    actions.nav_target = Some(PageId::Providers);
                }
                QuotaSetupAction::SwitchRemoteProvider {
                    node_id,
                    provider_id,
                } => {
                    if let Some(live) = &self.live {
                        if live.active_workspace.remote_id() == Some(node_id.as_str()) {
                            self.pending_remote_provider = None;
                            self.models_ui.focus_provider_group(provider_id);
                            actions.nav_target = Some(PageId::Providers);
                        } else {
                            self.pending_remote_provider = Some((node_id.clone(), provider_id));
                            let _ = live.tx.send(Command::SelectWorkspaceScope(
                                WorkspaceTarget::Remote(node_id),
                            ));
                        }
                    }
                }
            }
        }
        if let Some(next_manage) = actions.set_manage_quota_mode {
            manage_quota_mode = next_manage;
            ui.local_mut(
                "usage-quota-manage-mode",
                || false,
                |s| *s = manage_quota_mode,
            );
        }
        if let Some(qact) = actions.quota_display_action {
            let mut changed = false;
            if let Some(live) = &mut self.live {
                match qact {
                    QuotaDisplayAction::Move {
                        all_keys,
                        key,
                        delta,
                    } => changed = live.prefs.move_quota_provider(&all_keys, &key, delta),
                    QuotaDisplayAction::ToggleHide {
                        node_id,
                        plugin_id,
                        provider_id,
                    } => {
                        let _ = live.prefs.toggle_quota_provider_hidden_scoped(
                            node_id.as_deref(),
                            &plugin_id,
                            &provider_id,
                        );
                        changed = true;
                    }
                    QuotaDisplayAction::Reset => {
                        live.prefs.reset_quota_provider_prefs();
                        changed = true;
                    }
                }
            }
            if changed {
                self.persist_prefs();
            }
        }
        if actions.open_usage_marketplace {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Observer);
        }
        if let Some(target) = actions.nav_target {
            self.goto(target);
        }
        self.render_quota_key_dialog(ui);
    }

    fn render_quota_key_dialog(&mut self, ui: &mut Ui<'_>) {
        if self.quota_key_modal.is_none() {
            return;
        }
        let Some(tx) = self.live.as_ref().map(|l| l.tx.clone()) else {
            return;
        };
        let (p, reduce_motion) = (self.palette, self.reduce_motion);
        if let Some(outcome) = self
            .quota_key_modal
            .as_mut()
            .map(|m| m.render(ui, &p, &tx, reduce_motion))
            && outcome.closed
        {
            self.quota_key_modal = None;
            if outcome.added_pool.is_some() || outcome.updated_pool.is_some() {
                if let Some(live) = &mut self.live {
                    live.provider_quotas_loading = true;
                    let _ = live.tx.send(Command::RefreshProviderQuotas);
                }
                self.push_toast("管理密钥已保存，正在刷新额度", false);
            }
        }
    }
}
