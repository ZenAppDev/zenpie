pub use desktop_widgets::ui::usage::overview::*;

mod observers;
#[cfg(test)]
mod tests;

use super::{UsageTelemetrySummary, format_duration_ms, format_token_count};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    empty_state_card, label, padded_page, page_header_bar_with_title_slot, scroll_column,
};
use crate::ui::key_sheet::PoolKeyModalState;
use crate::ui::state::{format_synced_ago, pipeline_status_to_config};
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

        #[cfg(test)]
        TEST_USAGE_BOUNDS.with(|slot| slot.borrow_mut().clear());

        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let sidebar_pref_collapsed = self.sidebar_collapsed;
        let mut manage_quota_mode = ui.local("usage-quota-manage-mode", || false);
        let now_secs = zenpie_x::now_unix_secs();
        let usage_unavailable = live.usage.is_plugin_unavailable();
        let tel = live
            .usage
            .summary
            .as_ref()
            .filter(|s| s.available)
            .map(UsageTelemetrySummary::from_plugin_summary)
            .unwrap_or_else(|| UsageTelemetrySummary::from_traces(&live.traces));

        let subtitle = if usage_unavailable {
            "启用「用量记录与上下文分析」插件后可统计历史用量与缓存效率；下方仍可查看各供应商套餐额度"
                .to_string()
        } else {
            match live.usage_last_refreshed {
                Some(ts) => format!(
                    "实时统计模型用量、缓存效率与供应商额度 · 有新请求或切页时自动更新 · {}",
                    format_synced_ago(Some(ts))
                ),
                None => {
                    "实时统计模型用量、缓存效率与各供应商剩余额度（随事件自动更新）".to_string()
                }
            }
        };

        let req_val = format!("{}", tel.today_requests);
        let mut req_note_parts = vec![KpiNotePart::new(format!("对话 {}", tel.inference_requests))];
        if tel.tool_call_inference_requests > 0 {
            req_note_parts.push(KpiNotePart::new(format!(
                "含工具 {}",
                tel.tool_call_inference_requests
            )));
        }
        req_note_parts.push(KpiNotePart::new(format!("MCPs {}", tel.mcp_requests)));
        if tel.error_requests > 0 {
            req_note_parts.push(KpiNotePart::colored(
                format!("异常 {}", tel.error_requests),
                p.error,
            ));
        }
        let req_st = if tel.error_requests > 0 {
            Status::Error
        } else if tel.today_requests > 0 {
            Status::Ok
        } else {
            Status::Idle
        };

        let (input_val, output_val) = if tel.has_token_data {
            (
                format_token_count(tel.input_tokens),
                format_token_count(tel.output_tokens),
            )
        } else {
            ("0".to_string(), "0".to_string())
        };
        let token_note_parts = if tel.reasoning_tokens > 0 {
            vec![
                KpiNotePart::new(format!("累计 {}", format_token_count(tel.total_tokens()))),
                KpiNotePart::new(format!(
                    "含思考 {}",
                    format_token_count(tel.reasoning_tokens)
                )),
            ]
        } else if tel.has_token_data {
            vec![KpiNotePart::new(format!(
                "累计 {} Token",
                format_token_count(tel.total_tokens())
            ))]
        } else {
            vec![KpiNotePart::new("等待模型调用上报用量")]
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

        let latency_val = tel
            .avg_latency_ms
            .map(format_duration_ms)
            .unwrap_or_else(|| "—".into());
        let latency_note_parts = match (tel.avg_ttft_ms, tel.output_tokens_per_sec) {
            (Some(ttft), Some(tps)) => vec![
                KpiNotePart::new(format!("首字 {}", format_duration_ms(ttft))),
                KpiNotePart::new(format!("{tps:.1} tok/s")),
            ],
            (Some(ttft), None) => vec![KpiNotePart::new(format!(
                "首字延迟 {}",
                format_duration_ms(ttft)
            ))],
            (None, Some(tps)) => vec![KpiNotePart::new(format!("平均生成 {tps:.1} tok/s"))],
            (None, None) => vec![KpiNotePart::new("等待响应耗时统计")],
        };
        let latency_st = match tel.avg_ttft_ms {
            Some(ms) if ms >= 5_000 => Status::Warn,
            Some(_) => Status::Ok,
            None => Status::Idle,
        };

        let token_st = if tel.has_token_data {
            Status::Ok
        } else {
            Status::Idle
        };

        let kpi_cols = compute_kpi_grid_cols(ui.window_size().0, sidebar_pref_collapsed);
        let mut actions = UsageOverviewActions::default();

        padded_page(ui).gap(16.0).children(|ui| {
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

            scroll_column(ui).gap(20.0).children(|ui| {
                #[cfg(test)]
                let mut rendered_sections: Vec<&'static str> = Vec::new();

                if usage_unavailable {
                    #[cfg(test)]
                    rendered_sections.push("empty_state");
                    empty_state_card(
                        ui,
                        &p,
                        IconName::FileText,
                        "未启用「用量记录与上下文分析」插件",
                        "安装并启用该插件后，即可持久化统计历史请求、Token 用量、缓存命中率与上下文窗口组成。各供应商套餐额度与账户余额请前往「模型供应商」查看。",
                        |ui| {
                            ui.row().items_center().flex_wrap().gap(10.0).children(|ui| {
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
                    #[cfg(test)]
                    rendered_sections.push("kpi_strip");


                    ui.grid_cols(kpi_cols)
                        .w_fill()
                        .gap(12.0)
                        .items_stretch()
                        .children(|ui| {
                            render_kpi_card(ui, &p, 0, "今日请求", &req_note_parts, req_st, |ui| {
                                kpi_metric_text(ui, p.text_primary, &req_val);
                            });
                            render_kpi_card(
                                ui,
                                &p,
                                1,
                                "输入 / 输出 Token",
                                &token_note_parts,
                                token_st,
                                |ui| {
                                    let (_, in_resp) = ui
                                        .row()
                                        .items_baseline()
                                        .gap(3.0)
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                "输入",
                                            );
                                            kpi_metric_text(ui, p.text_primary, &input_val);
                                        });
                                    record_test_bound("kpi-token-input", in_resp.rect());
                                    label(ui, type_scale::SUB, p.text_tertiary, "/");
                                    let (_, out_resp) = ui
                                        .row()
                                        .items_baseline()
                                        .gap(3.0)
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                "输出",
                                            );
                                            kpi_metric_text(ui, p.text_primary, &output_val);
                                        });
                                    record_test_bound("kpi-token-output", out_resp.rect());
                                },
                            );
                            render_kpi_card(
                                ui,
                                &p,
                                2,
                                "缓存命中",
                                &cache_note_parts,
                                cache_st,
                                |ui| {
                                    kpi_metric_text(ui, cache_fg, &cache_val);
                                },
                            );
                            render_kpi_card(
                                ui,
                                &p,
                                3,
                                "平均耗时",
                                &latency_note_parts,
                                latency_st,
                                |ui| {
                                    kpi_metric_text(ui, p.text_primary, &latency_val);
                                },
                            );
                        });

                    render_usage_composition_card(ui, &p, &tel, tel.avg_thinking_ms);

                    #[cfg(test)]
                    rendered_sections.push("provider_quotas");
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


                    if !live.pipeline.observers.is_empty() {
                        #[cfg(test)]
                        rendered_sections.push("pipeline_observers");
                        render_pipeline_observer_section(
                            ui,
                            &p,
                            live,
                            sidebar_pref_collapsed,
                            &mut actions,
                        );
                    }
                }
                #[cfg(test)]
                TEST_USAGE_SECTIONS.with(|slot| *slot.borrow_mut() = rendered_sections);
            });
        });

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
