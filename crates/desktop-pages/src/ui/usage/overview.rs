use crate::ui::components::ContainerDynExt;
pub use desktop_widgets::ui::usage::overview::*;

mod observers;

use super::{UsageTelemetrySummary, format_duration_ms, format_token_count, format_usd};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::components::{
    empty_state_card, padded_page, page_header_bar_with_title_slot, scroll_column, status_pill,
    subtle_pill,
};
use crate::ui::key_sheet::PoolKeyModalState;
use crate::ui::state::{format_synced_ago, pipeline_status_to_config};
use analytics::{
    AnalyticsInteraction, BreakdownDimension, TrendMetric, active_range_key, active_range_label,
    render_budget_inline_bar, render_budget_rules_card, render_usage_analytics_grid,
    render_usage_breakdown_card, render_usage_filter_bar,
};
use cpui::Ui;
use cpui_icons::IconName;
use observers::render_pipeline_observer_section;
pub(in crate::ui) use observers::{
    observer_has_network_destination, resolve_observer_display_name,
};
use quota_cards::{QuotaSectionCtx, render_provider_quota_section};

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
        let now_secs = zenpie_x::now_unix_secs();
        let usage_unavailable = live.usage.is_plugin_unavailable();
        let active_summary = live.usage.summary.as_ref().filter(|s| s.available);
        let tel = active_summary
            .map(UsageTelemetrySummary::from_plugin_summary)
            .unwrap_or_else(|| UsageTelemetrySummary::from_traces(&live.traces));
        let budget = live.usage.budget.as_ref().filter(|b| b.available);
        let active_query = live.usage.query.clone();
        let range_lbl = active_range_label(active_range_key(&active_query));
        let show_analytics = active_summary.is_some();

        let subtitle = if usage_unavailable {
            "启用「用量记录与上下文分析」插件后可统计历史用量与缓存效率；下方仍可查看各供应商套餐额度"
                .to_string()
        } else {
            match live.usage_last_refreshed {
                Some(ts) => format!(
                    "模型用量归因、缓存效率、费用估算与供应商额度 · {}",
                    format_synced_ago(Some(ts))
                ),
                None => "实时统计模型用量归因、缓存效率、费用估算与各供应商剩余额度".to_string(),
            }
        };

        let req_count = if active_summary.is_some() {
            tel.total_requests
        } else {
            tel.today_requests
        };
        let req_val = format!("{req_count}");
        let error_rate = if req_count > 0 && tel.error_requests > 0 {
            Some((tel.error_requests as f64 / req_count as f64) * 100.0)
        } else {
            None
        };
        let mut req_note_parts = Vec::new();
        if let Some(tps) = tel.output_tokens_per_sec {
            req_note_parts.push(KpiNotePart::new(format!("{tps:.1} tok/s")));
        }
        if let Some(p95) = tel.p95_latency_ms {
            req_note_parts.push(KpiNotePart::new(format!("P95 {}", format_duration_ms(p95))));
        } else if let Some(ttft) = tel.avg_ttft_ms {
            req_note_parts.push(KpiNotePart::new(format!(
                "首字 {}",
                format_duration_ms(ttft)
            )));
        }
        if req_note_parts.is_empty() {
            req_note_parts.push(KpiNotePart::new(format!("对话 {}", tel.inference_requests)));
            if tel.mcp_requests > 0 {
                req_note_parts.push(KpiNotePart::new(format!("MCPs {}", tel.mcp_requests)));
            }
        }
        let req_st = if tel.error_requests > 0 {
            Status::Warn
        } else if req_count > 0 {
            Status::Ok
        } else {
            Status::Idle
        };

        let token_headline = if tel.has_token_data {
            format_token_count(tel.total_tokens())
        } else {
            "0".into()
        };
        let mut token_note_parts = Vec::new();
        if tel.has_token_data {
            token_note_parts.push(KpiNotePart::new(format!(
                "入 {}",
                format_token_count(tel.input_tokens)
            )));
            token_note_parts.push(KpiNotePart::new(format!(
                "出 {}",
                format_token_count(tel.output_tokens)
            )));
            if tel.cache_read_tokens > 0 {
                token_note_parts.push(KpiNotePart::new(format!(
                    "缓存读 {}",
                    format_token_count(tel.cache_read_tokens)
                )));
            }
            if tel.cache_write_tokens > 0 || tel.cache_write_1h_tokens > 0 {
                let cw = if tel.cache_write_1h_tokens > 0 {
                    format!(
                        "写 {}/1h {}",
                        format_token_count(tel.cache_write_tokens),
                        format_token_count(tel.cache_write_1h_tokens)
                    )
                } else {
                    format!("缓存写 {}", format_token_count(tel.cache_write_tokens))
                };
                token_note_parts.push(KpiNotePart::new(cw));
            }
            if tel.reasoning_tokens > 0 {
                token_note_parts.push(KpiNotePart::new(format!(
                    "推理 {}",
                    format_token_count(tel.reasoning_tokens)
                )));
            }
        } else {
            token_note_parts.push(KpiNotePart::new("等待模型调用上报用量"));
        }
        let token_st = if tel.has_token_data {
            Status::Ok
        } else {
            Status::Idle
        };

        let (cache_val, cache_fg, cache_st) = match tel.cache_hit_rate_pct {
            Some(rate) if rate >= 50.0 => (format!("{rate:.1}%"), p.ok, Status::Ok),
            Some(rate) if rate > 0.0 => (format!("{rate:.1}%"), p.accent_text(), Status::Ok),
            Some(rate) => (format!("{rate:.1}%"), p.text_primary, Status::Idle),
            None => ("—".into(), p.text_primary, Status::Idle),
        };
        let cache_note_parts = if tel.has_cache_data {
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
        } else if tel.has_token_data {
            vec![KpiNotePart::new("暂无供应商上报缓存统计")]
        } else {
            vec![KpiNotePart::new("支持提示词缓存命中统计")]
        };

        let has_subscription = active_summary.is_some_and(|s| {
            s.by_billing_mode
                .get("subscription")
                .is_some_and(|b| b.requests > 0)
        });
        let has_cost = tel.billed_cost_usd > 0.0 || tel.list_cost_usd > 0.0;
        let has_unpriced = tel.unpriced_requests > 0;
        let cost_val = if tel.billed_cost_usd > 0.0 {
            format_usd(tel.billed_cost_usd)
        } else if has_subscription && tel.list_cost_usd > 0.0 {
            "$0.00".into()
        } else if has_cost {
            format_usd(tel.billed_cost_usd)
        } else if has_unpriced {
            "未计价".into()
        } else {
            "$0.00".into()
        };
        let mut cost_note_parts = Vec::new();
        if has_subscription && tel.billed_cost_usd <= 0.0 && tel.list_cost_usd > 0.0 {
            cost_note_parts.push(KpiNotePart::new(format!(
                "标价折算 {} · 已含在套餐内",
                format_usd(tel.list_cost_usd)
            )));
        } else if tel.list_cost_usd > tel.billed_cost_usd + 1e-6 {
            cost_note_parts.push(KpiNotePart::new(format!(
                "标价折算 {}",
                format_usd(tel.list_cost_usd)
            )));
        } else if has_cost {
            cost_note_parts.push(KpiNotePart::new(format!("{range_lbl}实付估算")));
        } else if !has_unpriced {
            cost_note_parts.push(KpiNotePart::new("按量 / 订阅费用估算"));
        }
        if has_unpriced {
            cost_note_parts.push(KpiNotePart::new(format!(
                "{} 次未计价",
                tel.unpriced_requests
            )));
        }
        let cost_st = if has_unpriced {
            Status::Warn
        } else if has_cost {
            Status::Ok
        } else {
            Status::Idle
        };

        let viewport_w = ui.window_size().0;
        let kpi_cols = compute_kpi_grid_cols(viewport_w, sidebar_pref_collapsed);
        let mut actions = UsageOverviewActions::default();
        let mut analytics_out = AnalyticsInteraction::default();

        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar_with_title_slot(
                ui,
                &p,
                "用量与额度",
                Some(&subtitle),
                |ui| {
                    if !usage_unavailable
                        && ui
                            .button("刷新额度")
                            .icon(IconName::Refresh)
                            .ghost()
                            .icon_only()
                            .tooltip(if live.provider_quotas_loading {
                                "正在刷新额度…"
                            } else {
                                "刷新额度"
                            })
                            .disabled(live.provider_quotas_loading)
                            .clicked()
                    {
                        actions.refresh_quotas = true;
                    }
                },
                |ui| {
                    if ui.button("查看请求记录").ghost().clicked() {
                        actions.nav_target = Some(PageId::Requests);
                    }
                },
            );

            scroll_column(ui).gap(16.0).show(|ui| {
                if usage_unavailable {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::FileText,
                        "未启用「用量记录与上下文分析」插件",
                        "安装并启用该插件后，即可持久化统计历史请求、Token 用量、缓存命中率与上下文窗口组成。各供应商套餐额度与账户余额请前往「模型供应商」查看。",
                        |ui| {
                            ui.row().items_center().flex_wrap().gap(10.0).show(|ui| {
                                if ui.button("前往插件市场安装").primary().clicked() {
                                    actions.open_usage_marketplace = true;
                                }
                                if ui.button("前往模型供应商查看额度").outline().clicked() {
                                    actions.nav_target = Some(PageId::Providers);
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

                    ui.grid_cols(kpi_cols)
                        .w_fill()
                        .gap(12.0)
                        .items_stretch()
                        .show(|ui| {
                            render_kpi_card(
                                ui,
                                &p,
                                0,
                                &format!("总请求 · {range_lbl}"),
                                &req_note_parts,
                                req_st,
                                |ui| {
                                    kpi_metric_text(ui, p.text_primary, &req_val);
                                    if let Some(err_pct) = error_rate {
                                        status_pill(
                                            ui,
                                            &p,
                                            Status::Warn,
                                            format!("异常 {err_pct:.1}%"),
                                        );
                                    }
                                },
                            );
                            render_kpi_card(
                                ui,
                                &p,
                                1,
                                "Token 总量",
                                &token_note_parts,
                                token_st,
                                |ui| {
                                    kpi_metric_text(ui, p.text_primary, &token_headline);
                                },
                            );
                            render_kpi_card(
                                ui,
                                &p,
                                2,
                                "缓存命中率",
                                &cache_note_parts,
                                cache_st,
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
                            render_kpi_card(
                                ui,
                                &p,
                                3,
                                "费用估算",
                                &cost_note_parts,
                                cost_st,
                                |ui| {
                                    ui.column().w_fill().gap(6.0).show(|ui| {
                                        ui.row().items_center().gap(6.0).show(|ui| {
                                            kpi_metric_text(ui, p.text_primary, &cost_val);
                                            if has_subscription {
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

                    if let Some(sum) = active_summary {
                        render_usage_analytics_grid(
                            ui,
                            &p,
                            sum,
                            sidebar_pref_collapsed,
                            &mut trend_metric,
                            active_query.purpose.as_deref(),
                            &mut analytics_out,
                        );

                        render_usage_breakdown_card(
                            ui,
                            &p,
                            sum,
                            &mut breakdown_dim,
                            hide_accounts,
                            &mut analytics_out,
                        );
                    }

                    if tel.has_token_data || !show_analytics {
                        render_usage_composition_card(ui, &p, &tel, tel.avg_thinking_ms);
                    }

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

                    if let Some(b) = budget {
                        render_budget_rules_card(ui, &p, b);
                    }

                    if !live.pipeline.observers.is_empty() {
                        render_pipeline_observer_section(
                            ui,
                            &p,
                            live,
                            sidebar_pref_collapsed,
                            &mut actions,
                        );
                    }
                }
            });
        });

        ui.local_mut("usage-trend-metric", TrendMetric::default, |slot| {
            *slot = trend_metric;
        });
        ui.local_mut("usage-breakdown-dim", BreakdownDimension::default, |slot| {
            *slot = breakdown_dim;
        });

        let mut query_dirty = false;
        if let Some(next_range) = analytics_out.range_changed
            && let Some(live) = &mut self.live
        {
            live.usage.query.range = Some(next_range);
            query_dirty = true;
        }
        if let Some(next_bm) = analytics_out.billing_mode_changed
            && let Some(live) = &mut self.live
        {
            live.usage.query.billing_mode = next_bm;
            query_dirty = true;
        }
        if analytics_out.clear_query_filters
            && let Some(live) = &mut self.live
        {
            let range = live.usage.query.range.clone();
            live.usage.query = zenpie_api::UsageSummaryQuery {
                range,
                ..zenpie_api::UsageSummaryQuery::default()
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

        if actions.refresh_quotas
            && let Some(live) = &mut self.live
        {
            live.provider_quotas_loading = true;
            let _ = live.tx.send(Command::RefreshProviderQuotas);
        }
        if let Some(id) = actions.flush_observer_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::FlushObserver { id });
        }
        if let Some((idx, enabled)) = actions.toggle_observer
            && let Some(live) = &self.live
        {
            let mut cfg = pipeline_status_to_config(&live.pipeline);
            if let Some(item) = cfg.observers.get_mut(idx) {
                item.enabled = enabled;
                let _ = live.tx.send(Command::SavePipeline(cfg));
            }
        }
        if let Some(action) = actions.quota_setup_action {
            match action {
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
                QuotaSetupAction::GotoProvider(provider_id) => {
                    self.models_ui.selected_group = Some(provider_id);
                    actions.nav_target = Some(PageId::Providers);
                }
            }
        }
        if let Some(next_manage) = actions.set_manage_quota_mode {
            manage_quota_mode = next_manage;
            ui.local_mut(
                "usage-quota-manage-mode",
                || false,
                |slot| {
                    *slot = manage_quota_mode;
                },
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
                    } => {
                        changed = live.prefs.move_quota_provider(&all_keys, &key, delta);
                    }
                    QuotaDisplayAction::ToggleHide {
                        plugin_id,
                        provider_id,
                    } => {
                        let _ = live
                            .prefs
                            .toggle_quota_provider_hidden(&plugin_id, &provider_id);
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
        if let Some(plugin_id) = actions.inspect_observer_id {
            self.open_plugins(PluginSection::Installed, PluginCategory::Observer);
            self.open_plugin_inspector(plugin_id);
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
        let p = self.palette;
        let reduce_motion = self.reduce_motion;
        let outcome = self
            .quota_key_modal
            .as_mut()
            .map(|modal| modal.render(ui, &p, &tx, reduce_motion));
        if let Some(outcome) = outcome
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
