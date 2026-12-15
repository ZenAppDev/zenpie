//! `PageId::Usage` (`用量与额度`): compact 4-card KPI strip, Plugins-style responsive small-card
//! provider quota grid, inline management-key dialog, and usage observer plugin cards.

mod observers;
mod quota_cards;
#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;

use observers::render_pipeline_observer_section;
pub(in crate::ui) use observers::{
    observer_has_network_destination, resolve_observer_display_name,
};
use quota_cards::{QuotaSectionCtx, render_provider_quota_section};

use super::{UsageTelemetrySummary, format_duration_ms, format_token_count};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, label, padded_page, page_header_bar_with_title_slot, scroll_column,
    tonal_section,
};
use crate::ui::key_sheet::PoolKeyModalState;
use crate::ui::state::{format_synced_ago, pipeline_status_to_config};

/// Compact KPI primary readout scale (`18px`, SemiBold, `24px` line-height) — noticeably crisper
/// than `type_scale::METRIC` (`24px`) so paired `输入 / 输出` `B`-scale readouts stay balanced
/// without crowding or clipping across 960–1560px viewports.
const KPI_METRIC_SCALE: (f32, u16, f32) = (18.0, 600, 24.0);

#[cfg(test)]
std::thread_local! {
    static TEST_USAGE_SECTIONS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static TEST_USAGE_BOUNDS: std::cell::RefCell<std::collections::BTreeMap<String, cpui::Rect>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[cfg(test)]
pub(super) fn record_test_bound(key: impl Into<String>, rect: cpui::Rect) {
    TEST_USAGE_BOUNDS.with(|slot| {
        slot.borrow_mut().insert(key.into(), rect);
    });
}

#[cfg(not(test))]
pub(super) fn record_test_bound(_key: impl Into<String>, _rect: cpui::Rect) {}

/// Available horizontal content width inside the workspace sheet, matching `plugins/marketplace.rs`.
fn usage_content_avail_w(viewport_w: f32, sidebar_pref_collapsed: bool) -> f32 {
    let sidebar_w = if sidebar_pref_collapsed || sidebar_collapsed(viewport_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1 - 24.0)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(320.0)
}

/// Responsive 2/3-column small-card grid count (identical breakpoint contract to `plugins/marketplace.rs`).
pub(super) fn compute_usage_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let mut cols = grid_columns(viewport_w);
    let content_avail = usage_content_avail_w(viewport_w, sidebar_pref_collapsed);
    let calc_card_w = |n: usize| -> f32 {
        ((content_avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor()
    };
    while cols > 1 && calc_card_w(cols) < size::MIN_CARD_W {
        cols -= 1;
    }
    cols.max(1) as u32
}

/// Responsive KPI strip columns: 4 columns on standard/wide viewports, 2×2 on narrow widths so
/// large `B`-scale `输入 / 输出` readouts never crowd or clip.
fn compute_kpi_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let content_avail = usage_content_avail_w(viewport_w, sidebar_pref_collapsed);
    if content_avail >= 860.0 { 4 } else { 2 }
}

enum QuotaSetupAction {
    OpenPoolDialog {
        title: String,
        plugin_id: String,
        pool: String,
    },
    GotoProvider(String),
}

enum QuotaDisplayAction {
    Move {
        all_keys: Vec<String>,
        key: String,
        delta: isize,
    },
    ToggleHide {
        plugin_id: String,
        provider_id: String,
    },
    Reset,
}

#[derive(Default)]
struct UsageOverviewActions {
    nav_target: Option<PageId>,
    open_usage_marketplace: bool,
    refresh_quotas: bool,
    quota_setup_action: Option<QuotaSetupAction>,
    quota_display_action: Option<QuotaDisplayAction>,
    set_manage_quota_mode: Option<bool>,
    flush_observer_id: Option<String>,
    inspect_observer_id: Option<String>,
    toggle_observer: Option<(usize, bool)>,
}

fn kpi_metric_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl std::fmt::Display,
) -> cpui::Element<'u, 'a, cpui::Text> {
    label(ui, KPI_METRIC_SCALE, color, text).tabular_nums(true)
}

/// Atomic, non-wrapping sub-line metric chunk rendered inside a KPI card footer.
struct KpiNotePart {
    text: String,
    color: Option<u32>,
}

impl KpiNotePart {
    fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
        }
    }

    fn colored(text: impl Into<String>, color: u32) -> Self {
        Self {
            text: text.into(),
            color: Some(color),
        }
    }
}

fn render_kpi_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    title: &str,
    note_parts: &[KpiNotePart],
    status: Status,
    metric: impl FnOnce(&mut Ui<'_>),
) {
    let (_, card_resp) = ui.key(("usage-kpi-card", idx), |ui| {
        tonal_section(ui, p)
            .w_fill()
            .min_w(0.0)
            .px(16.0)
            .py(13.0)
            .gap(6.0)
            .border(1.0, c(p.hairline))
            .justify_between()
            .children_with_response(|ui| {
                ui.column().w_fill().min_w(0.0).gap(5.0).children(|ui| {
                    ui.row().w_fill().min_h(18.0).items_center().children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, title);
                    });
                    ui.flow()
                        .w_fill()
                        .min_h(24.0)
                        .items_center()
                        .gap(5.0)
                        .children(metric);
                });
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .min_h(18.0)
                    .items_start()
                    .gap(6.0)
                    .children(|ui| {
                        // Keep the status dot optically centered on line 1 even when note chunks
                        // wrap cleanly to a second row on narrow 4-column viewports.
                        ui.row()
                            .h(type_scale::CAPTION.2)
                            .items_center()
                            .children(|ui| {
                                dot(ui, p, status);
                            });
                        ui.flow()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap_x(10.0)
                            .gap_y(2.0)
                            .children(|ui| {
                                for (part_idx, part) in note_parts.iter().enumerate() {
                                    let (_, part_resp) =
                                        ui.row().items_center().children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                part.color.unwrap_or(p.text_secondary),
                                                &part.text,
                                            )
                                            .tabular_nums(true)
                                            .truncate();
                                        });
                                    record_test_bound(
                                        format!("kpi-note-{idx}-{part_idx}"),
                                        part_resp.rect(),
                                    );
                                }
                            });
                    });
            })
    });
    record_test_bound(format!("kpi-card-{idx}"), card_resp.rect());
}

impl ShellView {
    /// Render `PageId::Usage` (`用量与额度`).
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

        // ------------------------------------------------------------ 4-card KPI strip values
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
                    // Compact 4-card (or 2x2 on narrow viewports) KPI strip with smaller tabular
                    // readout and indivisible wrapping pairs so huge B-scale values never clip.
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

                    // Provider quota small-card grid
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

                    // Pipeline observers small-card grid (when configured)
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

        // Apply deferred page actions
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

        // Render optional in-page management key modal dialog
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
        let outcome = self
            .quota_key_modal
            .as_mut()
            .map(|modal| modal.render(ui, &p, &tx));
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
