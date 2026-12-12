//! `PageId::Usage` (`用量与额度`): 4-metric KPI strip, provider quota cards with progress bars,
//! inline management-key dialog, and usage observer plugin controls.

use std::sync::{Arc, Mutex};

use cpui::{Align, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_api::{AddPoolKeyRequest, ObserverCircuitState, ProviderQuotaStatus};

use super::{
    UsageTelemetrySummary, actionable_unconfigured_quotas, format_duration_ms,
    format_quota_balance, format_quota_money, format_quota_remaining, format_quota_reset_countdown,
    format_quota_window_detail, format_token_count, primary_quota_max_ratio, quota_window_ratio,
    visible_quota_entries,
};
use crate::hub::{Request as HubRequest, Response as HubResponse};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, label, mask_account, metric_text, padded_page,
    page_header_bar_with_title_slot, scroll_column, section_heading, status_pill, tonal_section,
    weight,
};
use crate::ui::state::{format_synced_ago, pipeline_status_to_config};

const QUOTA_KEY_DIALOG_KEY: &str = "usage-add-quota-key";

type KeyReplyRx = Arc<Mutex<UnboundedReceiver<(bool, Result<HubResponse, String>)>>>;

#[derive(Clone, Default)]
struct QuotaKeyModalState {
    open: bool,
    opened_in_ui: bool,
    title: String,
    plugin_id: String,
    pool: String,
    label_input: String,
    secret_input: String,
    saving: bool,
    error: Option<String>,
    reply_rx: Option<KeyReplyRx>,
}

enum QuotaSetupAction {
    OpenPoolDialog {
        title: String,
        plugin_id: String,
        pool: String,
    },
    GotoProvider(String),
}

impl ShellView {
    /// Render `PageId::Usage` (`用量与额度`).
    pub(super) fn live_usage_overview_page(&mut self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let now_secs = zenpie_x::now_unix_secs();
        let tel = UsageTelemetrySummary::from_traces(&live.traces);

        let subtitle = match live.usage_last_refreshed {
            Some(ts) => format!(
                "实时统计模型用量、缓存效率与供应商额度 · 每分钟自动刷新 · {}",
                format_synced_ago(Some(ts))
            ),
            None => "实时统计模型用量、缓存效率与各供应商剩余额度（每分钟自动刷新）".to_string(),
        };

        // ------------------------------------------------------------ 4-metric KPI strip values
        let req_val = format!("{}", tel.today_requests);
        let mut req_parts = Vec::new();
        if tel.tool_call_inference_requests > 0 {
            req_parts.push(format!(
                "对话 {}（含 {} 次工具调用）",
                tel.inference_requests, tel.tool_call_inference_requests
            ));
        } else {
            req_parts.push(format!("对话 {}", tel.inference_requests));
        }
        req_parts.push(format!("MCPs {}", tel.mcp_requests));
        if tel.error_requests > 0 {
            req_parts.push(format!("异常 {}", tel.error_requests));
        }
        let req_note = req_parts.join(" · ");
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
        let token_note = if tel.reasoning_tokens > 0 {
            format!(
                "累计 {} · 含 {} 思考",
                format_token_count(tel.total_tokens()),
                format_token_count(tel.reasoning_tokens)
            )
        } else if tel.has_token_data {
            format!("累计 {} Token", format_token_count(tel.total_tokens()))
        } else {
            "等待模型调用上报用量".into()
        };

        let (cache_val, cache_fg, cache_st) = match tel.cache_hit_rate_pct {
            Some(rate) if rate >= 50.0 => (format!("{rate:.1}%"), p.ok, Status::Ok),
            Some(rate) if rate > 0.0 => (format!("{rate:.1}%"), p.accent_text(), Status::Ok),
            Some(rate) => (format!("{rate:.1}%"), p.text_primary, Status::Idle),
            None => ("—".into(), p.text_primary, Status::Idle),
        };
        let cache_note = if tel.has_cache_data {
            format!(
                "读取 {} · 写入 {}",
                format_token_count(tel.cache_read_tokens),
                format_token_count(tel.cache_write_tokens)
            )
        } else if tel.has_token_data {
            "暂无供应商上报缓存统计".into()
        } else {
            "支持提示词缓存命中统计".into()
        };

        let latency_val = tel
            .avg_latency_ms
            .map(format_duration_ms)
            .unwrap_or_else(|| "—".into());
        let latency_note = match (tel.avg_ttft_ms, tel.output_tokens_per_sec) {
            (Some(ttft), Some(tps)) => {
                format!("首字 {} · {:.1} tok/s", format_duration_ms(ttft), tps)
            }
            (Some(ttft), None) => format!("首字延迟 {}", format_duration_ms(ttft)),
            (None, Some(tps)) => format!("平均生成 {tps:.1} tok/s"),
            (None, None) => "等待响应耗时统计".into(),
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

        let mut actions = UsageOverviewActions::default();

        padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar_with_title_slot(
                ui,
                &p,
                "用量与额度",
                Some(&subtitle),
                |ui| {
                    if ui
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
                // Equal-width 4-column KPI strip with locked baseline & tabular numerals
                tonal_section(ui, &p).py(16.0).px(4.0).children(|ui| {
                    ui.grid_cols(4).w_fill().items_stretch().children(|ui| {
                        render_kpi_cell(ui, &p, false, "今日请求", &req_note, req_st, |ui| {
                            metric_text(ui, p.text_primary, &req_val).truncate();
                        });
                        render_kpi_cell(
                            ui,
                            &p,
                            true,
                            "输入 / 输出 Token",
                            &token_note,
                            token_st,
                            |ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, "输入");
                                metric_text(ui, p.text_primary, &input_val);
                                label(ui, type_scale::BODY, p.text_tertiary, "/");
                                label(ui, type_scale::CAPTION, p.text_tertiary, "输出");
                                metric_text(ui, p.text_primary, &output_val);
                            },
                        );
                        render_kpi_cell(ui, &p, true, "缓存命中", &cache_note, cache_st, |ui| {
                            metric_text(ui, cache_fg, &cache_val).truncate();
                        });
                        render_kpi_cell(
                            ui,
                            &p,
                            true,
                            "平均耗时",
                            &latency_note,
                            latency_st,
                            |ui| {
                                metric_text(ui, p.text_primary, &latency_val).truncate();
                            },
                        );
                    });
                });

                // Provider quota section
                render_provider_quota_section(ui, &p, live, hide_accounts, now_secs, &mut actions);

                // Pipeline observers section (when configured)
                if !live.pipeline.observers.is_empty() {
                    render_pipeline_observer_section(ui, &p, live, &mut actions);
                }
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
                    ui.local_mut("usage-quota-modal", QuotaKeyModalState::default, |st| {
                        st.open = true;
                        st.opened_in_ui = false;
                        st.title = title;
                        st.plugin_id = plugin_id;
                        st.pool = pool;
                        st.label_input.clear();
                        st.secret_input.clear();
                        st.saving = false;
                        st.error = None;
                        st.reply_rx = None;
                    });
                }
                QuotaSetupAction::GotoProvider(provider_id) => {
                    self.models_ui.selected_group = Some(provider_id);
                    actions.nav_target = Some(PageId::Providers);
                }
            }
        }
        if let Some(target) = actions.nav_target {
            self.goto(target);
        }

        // Render optional in-page management key modal dialog
        self.render_quota_key_dialog(ui);
    }

    fn render_quota_key_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut state = ui.local("usage-quota-modal", QuotaKeyModalState::default);
        if !state.open {
            return;
        }

        let mut finished_ok = false;
        let received = state
            .reply_rx
            .as_ref()
            .and_then(|rx| rx.lock().ok().and_then(|mut guard| guard.try_recv().ok()));
        if let Some((_, res)) = received {
            state.saving = false;
            state.reply_rx = None;
            match res {
                Ok(_) => {
                    state.open = false;
                    finished_ok = true;
                }
                Err(err) => {
                    state.error = Some(err);
                }
            }
        }

        if finished_ok {
            ui.close_dialog(QUOTA_KEY_DIALOG_KEY);
            ui.local_mut("usage-quota-modal", QuotaKeyModalState::default, |slot| {
                *slot = QuotaKeyModalState::default();
            });
            if let Some(live) = &mut self.live {
                live.provider_quotas_loading = true;
                let _ = live.tx.send(Command::RefreshProviderQuotas);
            }
            self.push_toast("管理密钥已保存，正在刷新额度", false);
            return;
        }

        if !state.opened_in_ui {
            ui.open_dialog(QUOTA_KEY_DIALOG_KEY);
            state.opened_in_ui = true;
        }

        let p = self.palette;
        let mut submit = false;
        let mut cancel = false;

        ui.dialog(QUOTA_KEY_DIALOG_KEY)
            .title(&state.title)
            .children(|ui| {
                ui.column().w(420.0).gap(12.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "密钥将安全写入本地加密池 `{}/{}`，仅用于查询套餐用量与账户余额。",
                            state.plugin_id, state.pool
                        ),
                    );
                    ui.text_input(&mut state.label_input)
                        .w_fill()
                        .placeholder("备注名称（可选，例如：主账号管理密钥）");
                    let secret_resp = ui
                        .text_input(&mut state.secret_input)
                        .w_fill()
                        .password()
                        .revealable()
                        .placeholder("粘贴管理密钥（API Key / Token）")
                        .response();
                    if secret_resp.submitted()
                        && !state.saving
                        && !state.secret_input.trim().is_empty()
                    {
                        submit = true;
                    }
                    if let Some(err) = &state.error {
                        label(ui, type_scale::SUB, p.error, err);
                    }
                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("取消").ghost().disabled(state.saving).clicked() {
                                cancel = true;
                            }
                            if ui
                                .button(if state.saving {
                                    "保存中…"
                                } else {
                                    "保存密钥"
                                })
                                .primary()
                                .disabled(state.saving || state.secret_input.trim().is_empty())
                                .clicked()
                            {
                                submit = true;
                            }
                        });
                });
            });

        if cancel || ui.dialog_dismissed(QUOTA_KEY_DIALOG_KEY) {
            ui.close_dialog(QUOTA_KEY_DIALOG_KEY);
            state = QuotaKeyModalState::default();
        } else if submit && let Some(live) = &self.live {
            let (reply_tx, reply_rx) = tokio::sync::mpsc::unbounded_channel();
            let req = AddPoolKeyRequest {
                label: state.label_input.trim().to_string(),
                secret: state.secret_input.trim().to_string(),
                weight: 1,
                priority: 0,
            };
            let _ = live.tx.send(Command::Hub {
                request: Box::new(HubRequest::AddPoolKey {
                    plugin: state.plugin_id.clone(),
                    pool: state.pool.clone(),
                    req,
                }),
                reply: reply_tx,
            });
            state.saving = true;
            state.error = None;
            state.reply_rx = Some(Arc::new(Mutex::new(reply_rx)));
        }

        if state.saving {
            ui.request_repaint_after(std::time::Duration::from_millis(80));
        }

        ui.local_mut("usage-quota-modal", QuotaKeyModalState::default, |slot| {
            *slot = state;
        });
    }
}

#[derive(Default)]
struct UsageOverviewActions {
    nav_target: Option<PageId>,
    refresh_quotas: bool,
    quota_setup_action: Option<QuotaSetupAction>,
    flush_observer_id: Option<String>,
    toggle_observer: Option<(usize, bool)>,
}

fn render_kpi_cell(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    divider_left: bool,
    title: &str,
    note: &str,
    status: Status,
    metric: impl FnOnce(&mut Ui<'_>),
) {
    ui.row().w_fill().h_fill().items_stretch().children(|ui| {
        if divider_left {
            ui.column()
                .w(1.0)
                .h_fill()
                .my(2.0)
                .bg(c(p.outline_variant()));
        }
        ui.column().w_fill().px(18.0).gap(6.0).children(|ui| {
            ui.row().w_fill().h(20.0).items_center().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, title)
                    .w_fill()
                    .truncate();
            });
            ui.row()
                .w_fill()
                .h(32.0)
                .items_baseline()
                .gap(6.0)
                .children(metric);
            ui.row()
                .w_fill()
                .h(20.0)
                .items_center()
                .gap(6.0)
                .children(|ui| {
                    dot(ui, p, status);
                    label(ui, type_scale::SUB, p.text_secondary, note)
                        .tabular_nums(true)
                        .w_fill()
                        .truncate();
                });
        });
    });
}

fn render_provider_quota_section(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    live: &crate::ui::state::LiveMatrix,
    hide_accounts: bool,
    now_secs: u64,
    actions: &mut UsageOverviewActions,
) {
    let Some(resp) = &live.provider_quotas else {
        if live.provider_quotas_loading {
            tonal_section(ui, p).p(20.0).gap(8.0).children(|ui| {
                section_heading(ui, p, IconName::Diagram, "供应商额度与余额", |ui| {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        ui.spinner().size(13.0);
                        label(ui, type_scale::SUB, p.text_secondary, "正在查询额度信息…");
                    });
                });
            });
            return;
        }
        empty_state_card(
            ui,
            p,
            IconName::Diagram,
            "尚未查询供应商额度",
            "点击标题旁的刷新按钮，获取已配置模型供应商的套餐用量与账户余额。",
            |ui| {
                if ui.button("立即查询").primary().clicked() {
                    actions.refresh_quotas = true;
                }
            },
        );
        return;
    };

    let visible = visible_quota_entries(resp);
    let unconfigured = actionable_unconfigured_quotas(resp, &live.keypools);

    if visible.is_empty() && unconfigured.is_empty() {
        empty_state_card(
            ui,
            p,
            IconName::Diagram,
            "暂无可显示的供应商额度",
            "为支持额度查询的模型供应商填写密钥后，这里会自动展示套餐使用进度与余额。",
            |ui| {
                if ui.button("前往模型供应商").outline().clicked() {
                    actions.nav_target = Some(PageId::Providers);
                }
            },
        );
        return;
    }

    let sync_note = if live.provider_quotas_loading {
        format!("{} · 刷新中…", format_synced_ago(Some(resp.fetched_at)))
    } else {
        format_synced_ago(Some(resp.fetched_at))
    };
    let heading_title = if visible.is_empty() {
        "供应商额度与余额".to_string()
    } else {
        format!("供应商额度与余额（{}）", visible.len())
    };

    tonal_section(ui, p).p(20.0).gap(14.0).children(|ui| {
        section_heading(ui, p, IconName::Diagram, heading_title, |ui| {
            label(ui, type_scale::SUB, p.text_secondary, &sync_note);
        });

        for entry in visible {
            let raw_title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let title = mask_account(&raw_title, hide_accounts);

            let (status_dot, tier_label) = match entry.status {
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
                            .map(|t| mask_account(t, hide_accounts))
                    });
                    (st, tier)
                }
                ProviderQuotaStatus::Error => (Status::Error, None),
                _ => continue,
            };

            hairline_h(ui, p);
            ui.key(
                ("quota-entry", &entry.plugin_id, &entry.provider_id),
                |ui| {
                    ui.column().w_fill().pt(4.0).gap(10.0).children(|ui| {
                        // Header row: status dot + title + optional tier | right balance / status pill
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                    dot(ui, p, status_dot);
                                    label(ui, type_scale::GROUP, p.text_primary, &title).truncate();
                                    if let Some(tier) = &tier_label {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!("· {tier}"),
                                        )
                                        .truncate();
                                    }
                                });

                                match entry.status {
                                    ProviderQuotaStatus::Ok => {
                                        if let Some(snap) = &entry.quota {
                                            if let Some(bal) = format_quota_balance(snap) {
                                                let color = if snap.balance.is_some_and(|b| b < 0.0)
                                                {
                                                    p.error
                                                } else {
                                                    p.text_primary
                                                };
                                                label(ui, (18.0, 600, 24.0), color, bal)
                                                    .font_weight(weight(600))
                                                    .tabular_nums(true);
                                            } else if let Some(acc) = snap
                                                .account_status
                                                .as_deref()
                                                .map(str::trim)
                                                .filter(|v| !v.is_empty())
                                            {
                                                status_pill(
                                                    ui,
                                                    p,
                                                    status_dot,
                                                    mask_account(acc, hide_accounts),
                                                );
                                            }
                                        }
                                    }
                                    ProviderQuotaStatus::Error => {
                                        status_pill(ui, p, Status::Error, "查询失败");
                                    }
                                    _ => {}
                                }
                            });

                        // Body details
                        match entry.status {
                            ProviderQuotaStatus::Ok => {
                                if let Some(snap) = &entry.quota {
                                    if let Some(warn) = snap
                                        .warning
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        label(ui, type_scale::SUB, p.warn, warn);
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
                                        meta_parts.push(format!(
                                            "状态 {}",
                                            mask_account(status, hide_accounts)
                                        ));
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
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            meta_parts.join(" · "),
                                        );
                                    }

                                    for win in &snap.windows {
                                        let ratio = quota_window_ratio(win);
                                        let detail =
                                            format_quota_window_detail(win, snap.unit.as_deref());
                                        let remaining =
                                            format_quota_remaining(win, snap.unit.as_deref());
                                        let reset = format_quota_reset_countdown(win, now_secs);

                                        let mut numbers_text = detail;
                                        if let Some(rem) = remaining {
                                            numbers_text.push_str(&format!(" · {rem}"));
                                        }

                                        ui.row()
                                            .w_fill()
                                            .min_h(24.0)
                                            .items_center()
                                            .justify_between()
                                            .gap(16.0)
                                            .children(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .items_center()
                                                    .gap(14.0)
                                                    .children(|ui| {
                                                        ui.row().w(168.0).items_center().children(
                                                            |ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    p.text_secondary,
                                                                    &win.name,
                                                                )
                                                                .w_fill()
                                                                .truncate();
                                                            },
                                                        );

                                                        if let Some(r) = ratio {
                                                            let bar_color = if r >= 0.95 {
                                                                p.error
                                                            } else if r >= 0.80 {
                                                                p.warn
                                                            } else {
                                                                p.primary()
                                                            };
                                                            let fill_w = (200.0_f32 * r)
                                                                .round()
                                                                .clamp(0.0, 200.0);
                                                            ui.row()
                                                                .w(200.0)
                                                                .h(8.0)
                                                                .rounded_full()
                                                                .bg(c(p.surface_container_high()))
                                                                .overflow_hidden()
                                                                .children(|ui| {
                                                                    if fill_w > 0.0 {
                                                                        ui.row()
                                                                            .w(fill_w)
                                                                            .h_fill()
                                                                            .rounded_full()
                                                                            .bg(c(bar_color));
                                                                    }
                                                                });
                                                        }

                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_primary,
                                                            &numbers_text,
                                                        )
                                                        .tabular_nums(true)
                                                        .w_fill()
                                                        .truncate();
                                                    });

                                                if let Some(r) = &reset {
                                                    ui.row()
                                                        .min_w(148.0)
                                                        .items_center()
                                                        .justify_end()
                                                        .children(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::SUB,
                                                                p.text_tertiary(),
                                                                r,
                                                            )
                                                            .tabular_nums(true)
                                                            .text_align(Align::End)
                                                            .truncate();
                                                        });
                                                }
                                            });
                                    }
                                }
                            }
                            ProviderQuotaStatus::Error => {
                                let err = entry
                                    .message
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("查询该供应商额度失败，请稍后重试。");
                                label(ui, type_scale::SUB, p.error, err);
                            }
                            _ => {}
                        }
                    });
                },
            );
        }

        for entry in unconfigured {
            let raw_title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let title = mask_account(&raw_title, hide_accounts);
            let hint = entry
                .message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("尚未填写管理密钥，补充后即可实时查看剩余套餐与账户余额。");
            let quota_pool = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            hairline_h(ui, p);
            ui.key(
                ("quota-setup", &entry.plugin_id, &entry.provider_id),
                |ui| {
                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .items_center()
                        .justify_between()
                        .gap(16.0)
                        .children(|ui| {
                            ui.column().w_fill().gap(3.0).children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    dot(ui, p, Status::Warn);
                                    label(ui, type_scale::BODY, p.text_primary, &title);
                                });
                                label(ui, type_scale::SUB, p.text_secondary, hint);
                            });
                            if ui.button("去填写管理密钥").outline().clicked() {
                                actions.quota_setup_action = match quota_pool {
                                    Some(pool) => Some(QuotaSetupAction::OpenPoolDialog {
                                        title: format!("填写管理密钥 · {raw_title}"),
                                        plugin_id: entry.plugin_id.clone(),
                                        pool,
                                    }),
                                    None => Some(QuotaSetupAction::GotoProvider(
                                        entry.provider_id.clone(),
                                    )),
                                };
                            }
                        });
                },
            );
        }
    });
}

fn render_pipeline_observer_section(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    live: &crate::ui::state::LiveMatrix,
    actions: &mut UsageOverviewActions,
) {
    tonal_section(ui, p).p(20.0).gap(12.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Settings,
            format!("用量统计插件（{}）", live.pipeline.observers.len()),
            |_| {},
        );

        for (idx, obs) in live.pipeline.observers.iter().enumerate() {
            let (st, status_desc) = match obs.circuit_state {
                ObserverCircuitState::Open => (Status::Error, "已暂停"),
                ObserverCircuitState::HalfOpen => (Status::Warn, "恢复中"),
                _ => {
                    if !obs.active || !obs.enabled {
                        (Status::Idle, "未开启")
                    } else if obs.dropped_events > 0 {
                        (Status::Warn, "部分丢弃")
                    } else {
                        (Status::Ok, "运行正常")
                    }
                }
            };

            hairline_h(ui, p);
            ui.key(("obs-row", idx, &obs.plugin_id), |ui| {
                ui.row()
                    .w_fill()
                    .pt(2.0)
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(3.0).children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, &obs.plugin_id);
                                status_pill(ui, p, st, status_desc);
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "已上报 {} 条 · 待发送 {} · 丢弃 {}",
                                    obs.delivered_events,
                                    obs.queued,
                                    obs.dropped_events + obs.circuit_open_drops
                                ),
                            )
                            .tabular_nums(true)
                            .w_fill()
                            .truncate();
                        });

                        ui.row().items_center().gap(10.0).children(|ui| {
                            if ui.button("立即导出").outline().clicked() {
                                actions.flush_observer_id = Some(obs.plugin_id.clone());
                            }
                            let mut enabled = obs.enabled;
                            if ui.switch(&mut enabled, "").changed() {
                                actions.toggle_observer = Some((idx, enabled));
                            }
                        });
                    });
            });
        }
    });
}
