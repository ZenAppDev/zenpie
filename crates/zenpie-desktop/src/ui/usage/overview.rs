//! `PageId::Usage` (`用量与额度`): 4-metric KPI strip, provider quota cards, and usage plugin rows.

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{ObserverCircuitState, ProviderQuotaStatus};

use super::{
    UsageTelemetrySummary, actionable_unconfigured_quotas, format_duration_ms,
    format_quota_balance, format_quota_money, format_quota_remaining, format_quota_reset_countdown,
    format_quota_window_detail, format_token_count, primary_quota_max_ratio, quota_window_ratio,
    requests_scroll_column, visible_quota_entries,
};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, mask_account, metric_text, page_header_bar, section_heading,
    status_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::open_add_key_sheet;
use crate::ui::state::{LiveMatrix, format_synced_ago, pipeline_status_to_config};

impl ShellView {
    #[inline(never)]
    pub(super) fn live_usage_overview_page(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let tel = UsageTelemetrySummary::from_traces(&live.traces);

        let subtitle = match live.usage_last_refreshed {
            Some(ts) => format!(
                "实时统计模型用量、缓存效率与供应商额度 · {}",
                format_synced_ago(Some(ts))
            ),
            None => "实时统计模型用量、缓存效率与各供应商剩余额度".to_string(),
        };

        let header = page_header_bar(
            p,
            "用量与额度",
            Some(subtitle.into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("usage-goto-requests")
                            .label("查看请求记录")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Requests);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("usage-quota-refresh")
                            .label(if live.provider_quotas_loading {
                                "查询中…"
                            } else {
                                "刷新额度"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(live.provider_quotas_loading)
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
        req_parts.push(format!("MCP {}", tel.mcp_requests));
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

        let token_val = if tel.has_token_data {
            format!(
                "{} / {}",
                format_token_count(tel.input_tokens),
                format_token_count(tel.output_tokens)
            )
        } else {
            "0 / 0".into()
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

        let kpis = [
            ("今日请求", req_val, req_note, p.text_primary, req_st),
            (
                "输入 / 输出 Token",
                token_val,
                token_note,
                p.text_primary,
                if tel.has_token_data {
                    Status::Ok
                } else {
                    Status::Idle
                },
            ),
            ("缓存命中", cache_val, cache_note, cache_fg, cache_st),
            (
                "平均耗时",
                latency_val,
                latency_note,
                p.text_primary,
                latency_st,
            ),
        ];

        let mut kpi_strip = tonal_section(p)
            .flex_shrink_0()
            .flex_row()
            .py(px(18.))
            .px(px(6.));
        for (idx, (label, val, note, fg, st)) in kpis.into_iter().enumerate() {
            kpi_strip = kpi_strip.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(idx > 0, |d| {
                        d.border_l_1().border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(type_scale::SUB, p.text_secondary, label))
                    .child(metric_text(fg, val))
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

        let mut body = requests_scroll_column("live-usage-scroll")
            .gap(px(20.))
            .child(kpi_strip)
            .child(self.provider_quota_section(live, cx));

        if !live.pipeline.observers.is_empty() {
            body = body.child(self.pipeline_observer_section(live, cx));
        }

        self.padded()
            .min_h_0()
            .overflow_hidden()
            .gap(px(16.))
            .child(header.flex_shrink_0())
            .child(body)
            .into_any_element()
    }

    #[inline(never)]
    fn provider_quota_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let now_secs = zenpie_x::now_unix_secs();

        let Some(resp) = &live.provider_quotas else {
            if live.provider_quotas_loading {
                return tonal_section(p)
                    .flex_shrink_0()
                    .p(px(20.))
                    .gap(px(8.))
                    .child(section_heading(
                        p,
                        IconName::ChartPie,
                        "供应商额度与余额",
                        Some(
                            text(type_scale::SUB, p.text_secondary, "正在查询额度信息…")
                                .into_any_element(),
                        ),
                    ))
                    .into_any_element();
            }
            return empty_state_card(
                p,
                IconName::ChartPie,
                "尚未查询供应商额度",
                "点击右上角「刷新额度」，获取已配置模型供应商的套餐用量与账户余额。",
                Some(
                    Button::new("quota-empty-refresh")
                        .label("立即查询")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.provider_quotas_loading = true;
                                let _ = live.tx.send(Command::RefreshProviderQuotas);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .flex_shrink_0()
            .into_any_element();
        };

        let visible = visible_quota_entries(resp);
        let unconfigured = actionable_unconfigured_quotas(resp, &live.keypools);

        if visible.is_empty() && unconfigured.is_empty() {
            return empty_state_card(
                p,
                IconName::ChartPie,
                "暂无可显示的供应商额度",
                "为支持额度查询的模型供应商填写密钥后，这里会自动展示套餐使用进度与余额。",
                Some(
                    Button::new("quota-goto-providers")
                        .label("前往模型供应商")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Providers);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .flex_shrink_0()
            .into_any_element();
        }

        let sync_note = if live.provider_quotas_loading {
            format!("{} · 刷新中…", format_synced_ago(Some(resp.fetched_at)))
        } else {
            format_synced_ago(Some(resp.fetched_at))
        };

        let mut container = tonal_section(p)
            .flex_shrink_0()
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::ChartPie,
                if visible.is_empty() {
                    "供应商额度与余额".to_string()
                } else {
                    format!("供应商额度与余额（{}）", visible.len())
                },
                Some(text(type_scale::SUB, p.text_secondary, sync_note).into_any_element()),
            ));

        for entry in visible {
            let raw_title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let title = mask_account(&raw_title, hide_accounts);

            let (status_dot, tier_label, right_el) = match entry.status {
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
                    let right = snap.and_then(|s| {
                        if let Some(bal) = format_quota_balance(s) {
                            let color = if s.balance.is_some_and(|b| b < 0.0) {
                                p.error
                            } else {
                                p.text_primary
                            };
                            Some(
                                text((18., 600, 24.), color, bal)
                                    .font_weight(weight(600))
                                    .into_any_element(),
                            )
                        } else {
                            s.account_status
                                .as_deref()
                                .map(str::trim)
                                .filter(|v| !v.is_empty())
                                .map(|v| {
                                    status_pill(p, st, mask_account(v, hide_accounts))
                                        .into_any_element()
                                })
                        }
                    });
                    (st, tier, right)
                }
                ProviderQuotaStatus::Error => (
                    Status::Error,
                    None,
                    Some(status_pill(p, Status::Error, "查询失败").into_any_element()),
                ),
                _ => continue,
            };

            let mut header_left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(dot(p, status_dot))
                .child(
                    text(type_scale::GROUP, p.text_primary, title)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                );
            if let Some(tier) = tier_label {
                header_left = header_left.child(
                    text(type_scale::SUB, p.text_secondary, format!("· {tier}"))
                        .whitespace_nowrap(),
                );
            }

            let mut row = div()
                .pt(px(14.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .child(header_left)
                        .when_some(right_el, |d, el| d.child(div().flex_none().child(el))),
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
                            row = row.child(text(type_scale::SUB, p.warn, warn.to_string()));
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
                            meta_parts
                                .push(format!("状态 {}", mask_account(status, hide_accounts)));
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
                            row = row.child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                meta_parts.join(" · "),
                            ));
                        }

                        for win in &snap.windows {
                            let ratio = quota_window_ratio(win);
                            let detail = format_quota_window_detail(win, snap.unit.as_deref());
                            let remaining = format_quota_remaining(win, snap.unit.as_deref());
                            let reset = format_quota_reset_countdown(win, now_secs);

                            let mut numbers_text = detail;
                            if let Some(rem) = remaining {
                                numbers_text.push_str(&format!(" · {rem}"));
                            }

                            let mut bar_row = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div().w(px(136.)).flex_none().child(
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
                                    p.primary()
                                };
                                let fill_w = (200.0_f32 * r).round().clamp(0.0, 200.0);
                                bar_row = bar_row.child(
                                    div()
                                        .w(px(200.))
                                        .h(px(8.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(p.surface_container_high()))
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

                            bar_row = bar_row.child(
                                text(type_scale::SUB, p.text_primary, numbers_text)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            );

                            row = row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(bar_row)
                                    .when_some(reset, |d, r| {
                                        d.child(
                                            text(type_scale::SUB, p.text_tertiary(), r)
                                                .flex_none()
                                                .whitespace_nowrap(),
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
                        .unwrap_or("查询该供应商额度失败，请稍后重试。");
                    row = row.child(text(type_scale::SUB, p.error, err.to_string()));
                }
                _ => {}
            }

            container = container.child(row);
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
            let plugin_id = entry.plugin_id.clone();
            let provider_id = entry.provider_id.clone();
            let quota_pool = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let sheet_title = format!("填写管理密钥 · {raw_title}");
            let tx_add = live.tx.clone();

            container = container.child(
                div()
                    .pt(px(14.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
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
                                    .child(dot(p, Status::Warn))
                                    .child(text(type_scale::BODY, p.text_primary, title)),
                            )
                            .child(text(type_scale::SUB, p.text_secondary, hint.to_string())),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "quota-setup-{}-{}",
                            entry.plugin_id, entry.provider_id
                        )))
                        .label("去填写管理密钥")
                        .outline()
                        .compact()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if let Some(pool) = &quota_pool {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_add.clone(),
                                        plugin_id.clone(),
                                        pool.clone(),
                                        sheet_title.clone(),
                                    );
                                } else {
                                    crate::ui::models::select_provider_group(
                                        provider_id.clone(),
                                        cx,
                                    );
                                    this.goto(PageId::Providers);
                                    cx.notify();
                                }
                            },
                        )),
                    ),
            );
        }

        container.into_any_element()
    }

    #[inline(never)]
    fn pipeline_observer_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut section = tonal_section(p)
            .flex_shrink_0()
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Settings2,
                format!("用量统计插件（{}）", live.pipeline.observers.len()),
                None,
            ));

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
            let flush_id = obs.plugin_id.clone();
            section =
                section.child(
                    div()
                        .pt(px(12.))
                        .border_t_1()
                        .border_color(c(p.outline_variant()))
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
                                        .child(text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            obs.plugin_id.clone(),
                                        ))
                                        .child(status_pill(p, st, status_desc)),
                                )
                                .child(
                                    text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "已上报 {} 条 · 待发送 {} · 丢弃 {}",
                                            obs.delivered_events,
                                            obs.queued,
                                            obs.dropped_events + obs.circuit_open_drops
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
                                .gap(px(10.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "obs-flush-{}",
                                        obs.plugin_id
                                    )))
                                    .label("立即导出")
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
                                )
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "obs-switch-{}",
                                        obs.plugin_id
                                    )))
                                    .checked(obs.enabled)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(live) = &this.live {
                                            let mut cfg = pipeline_status_to_config(&live.pipeline);
                                            if let Some(item) = cfg.observers.get_mut(idx) {
                                                item.enabled = *checked;
                                                let _ = live.tx.send(Command::SavePipeline(cfg));
                                            }
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
        }
        section.into_any_element()
    }
}
