use super::{QuotaDisplayAction, QuotaSetupAction, UsageOverviewActions, compute_usage_grid_cols};
use crate::pages::Status;
use crate::plugins::resolve_plugin_icon_svg;
use crate::prefs::quota_provider_key;
use crate::shell::PageId;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    ContainerDynExt, c_alpha, dot, empty_state_card, hairline_h, label, mask_account, mono_chip,
    progress_bar, section_heading, state_layer_hover, status_pill, subtle_pill, surface_card,
    weight,
};
use crate::ui::state::{LiveMatrix, format_synced_ago};
use crate::ui::svg_icon::plugin_icon_badge;
use crate::ui::usage::{
    actionable_unconfigured_quotas, format_quota_balance, format_quota_money, format_quota_number,
    format_quota_remaining, format_quota_reset_countdown, format_quota_window_detail,
    primary_quota_max_ratio, quota_window_ratio, visible_quota_entries,
};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{
    ProviderQuotaEntry, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
};

pub fn quota_snapshot_status_and_tier(
    snap: &ProviderQuotaSnapshot,
    hide_accounts: bool,
) -> (Status, Option<String>) {
    let warn = snap.healthy == Some(false)
        || snap
            .warning
            .as_deref()
            .is_some_and(|w| !w.trim().is_empty())
        || snap.balance.is_some_and(|b| b < 0.0)
        || primary_quota_max_ratio(snap) >= 0.85;
    let tier = snap
        .tier
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| mask_account(t, hide_accounts));
    (if warn { Status::Warn } else { Status::Ok }, tier)
}

pub fn format_quota_window_compact(
    win: &ProviderQuotaWindow,
    snap_unit: Option<&str>,
) -> (String, Option<String>) {
    let unit = win
        .unit
        .as_deref()
        .or(snap_unit)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let u_suf = unit.map(|u| format!(" {u}")).unwrap_or_default();
    let Some(pct) = quota_window_ratio(win).map(|r| r as f64 * 100.0) else {
        return (format_quota_window_detail(win, snap_unit), None);
    };
    let sub = match (win.used, win.limit) {
        (Some(u), Some(l)) if u.is_finite() && l.is_finite() && l > 0.0 => {
            Some(if unit == Some("%") && (l - 100.0).abs() < 1e-6 {
                format!("剩余 {}%", format_quota_number((l - u).max(0.0)))
            } else {
                let mut base = format!(
                    "{} / {}{u_suf}",
                    format_quota_number(u),
                    format_quota_number(l)
                );
                if let Some(rem) = format_quota_remaining(win, snap_unit) {
                    base.push_str(&format!(" · {rem}"));
                }
                base
            })
        }
        (None, Some(l)) if l.is_finite() => Some(format!("上限 {}{u_suf}", format_quota_number(l))),
        (Some(u), None) if u.is_finite() => Some(format!("已用 {}{u_suf}", format_quota_number(u))),
        _ => None,
    };
    (format!("{}%", format_quota_number(pct)), sub)
}

pub struct QuotaSectionCtx {
    pub sidebar_pref_collapsed: bool,
    pub hide_accounts: bool,
    pub manage_mode: bool,
    pub now_secs: u64,
}

pub fn render_provider_quota_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    sec: QuotaSectionCtx,
    actions: &mut UsageOverviewActions,
) {
    let QuotaSectionCtx {
        sidebar_pref_collapsed,
        hide_accounts,
        manage_mode,
        now_secs,
    } = sec;
    let Some(resp) = &live.provider_quotas else {
        if live.provider_quotas_loading {
            ui.column().w_fill().gap(12.0).show(|ui| {
                section_heading(ui, p, IconName::Diagram, "供应商额度与余额", |ui| {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        ui.spinner().size(13.0);
                        label(ui, type_scale::SUB, p.text_secondary, "正在查询额度信息…");
                    });
                });
                surface_card(ui, p).p(20.0).show(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "正在向已配置的模型供应商拉取套餐使用进度与账户余额…",
                    );
                });
            });
        } else {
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
        }
        return;
    };

    let ordered_all =
        live.prefs
            .order_and_filter_quota_items(visible_quota_entries(resp), true, |e| {
                (&e.plugin_id, &e.provider_id)
            });
    let hidden_count = ordered_all
        .iter()
        .filter(|e| {
            live.prefs
                .is_quota_provider_hidden(&e.plugin_id, &e.provider_id)
        })
        .count();
    let ordered_len = ordered_all.len();
    let unconfigured = actionable_unconfigured_quotas(resp, &live.keypools);
    if ordered_len == 0 && unconfigured.is_empty() {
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
    let shown = ordered_len.saturating_sub(hidden_count);
    let heading = if ordered_len == 0 {
        "供应商额度与余额".into()
    } else if hidden_count > 0 {
        format!("供应商额度与余额（{shown}/{ordered_len}）")
    } else {
        format!("供应商额度与余额（{shown}）")
    };
    let has_custom = !live.prefs.quota_provider_order.is_empty()
        || !live.prefs.hidden_quota_providers.is_empty();
    let all_keys: Vec<String> = if manage_mode {
        ordered_all
            .iter()
            .map(|e| quota_provider_key(&e.plugin_id, &e.provider_id))
            .collect()
    } else {
        vec![]
    };
    let visible: Vec<&ProviderQuotaEntry> = if manage_mode {
        ordered_all
    } else {
        ordered_all
            .into_iter()
            .filter(|e| {
                !live
                    .prefs
                    .is_quota_provider_hidden(&e.plugin_id, &e.provider_id)
            })
            .collect()
    };
    let cols = compute_usage_grid_cols(ui.window_size().0, sidebar_pref_collapsed);

    ui.column().w_fill().gap(12.0).show(|ui| {
        section_heading(ui, p, IconName::Diagram, heading, |ui| {
            ui.row().items_center().flex_wrap().gap(8.0).show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, &sync_note);
                if ui.button("去模型供应商管理").ghost().clicked() {
                    actions.nav_target = Some(PageId::Providers);
                }
                if ordered_len > 0 {
                    if manage_mode && has_custom && ui.button("恢复默认").ghost().clicked() {
                        actions.quota_display_action = Some(QuotaDisplayAction::Reset);
                    }
                    let lbl = if manage_mode {
                        "完成排序".into()
                    } else if hidden_count > 0 {
                        format!("管理显示（已隐藏 {hidden_count}）")
                    } else {
                        "管理显示 / 排序".into()
                    };
                    let btn = ui.button(&lbl);
                    if if manage_mode {
                        btn.primary().clicked()
                    } else {
                        btn.outline().clicked()
                    } {
                        actions.set_manage_quota_mode = Some(!manage_mode);
                    }
                }
            });
        });
        if !manage_mode && visible.is_empty() && hidden_count > 0 {
            surface_card(ui, p).px(16.0).py(12.0).show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(12.0)
                    .show(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "已隐藏 {hidden_count} 个供应商额度卡片（主窗口与托盘小窗同步生效）"
                            ),
                        );
                        ui.row().items_center().gap(8.0).show(|ui| {
                            if ui.button("管理显示").outline().clicked() {
                                actions.set_manage_quota_mode = Some(true);
                            }
                            if ui.button("全部恢复显示").primary().clicked() {
                                actions.quota_display_action = Some(QuotaDisplayAction::Reset);
                            }
                        });
                    });
            });
        }
        if !visible.is_empty() || !unconfigured.is_empty() {
            let visible_len = visible.len();
            ui.grid_cols(cols)
                .w_fill()
                .gap(size::GRID_GAP)
                .items_stretch()
                .show(|ui| {
                    for (idx, entry) in visible.into_iter().enumerate() {
                        render_quota_card(
                            ui,
                            p,
                            live,
                            entry,
                            QuotaCardCtx {
                                idx,
                                visible_len,
                                hide_accounts,
                                manage_mode,
                                now_secs,
                                all_keys: &all_keys,
                            },
                            actions,
                        );
                    }
                    for entry in unconfigured {
                        render_unconfigured_quota_card(ui, p, live, entry, hide_accounts, actions);
                    }
                });
        }
    });
}

fn render_quota_card_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    entry: &ProviderQuotaEntry,
    title: &str,
    title_color: u32,
    right: impl FnOnce(&mut Ui<'_>),
) {
    let icon_svg = resolve_plugin_icon_svg(
        &entry.plugin_id,
        live.local_plugins.as_ref(),
        live.remote_catalog.as_ref(),
    );
    ui.row()
        .w_fill()
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(10.0)
        .show(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .show(|ui| {
                    plugin_icon_badge(ui, p, &entry.plugin_id, icon_svg, IconName::Cpu, 34.0, 17.0);
                    ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                        label(ui, type_scale::GROUP, title_color, title)
                            .w_fill()
                            .truncate();
                        label(ui, type_scale::CAPTION, p.text_tertiary, &entry.provider_id)
                            .w_fill()
                            .truncate();
                    });
                });
            ui.row().items_center().gap(6.0).show(|ui| right(ui));
        });
}

pub struct QuotaCardCtx<'a> {
    pub idx: usize,
    pub visible_len: usize,
    pub hide_accounts: bool,
    pub manage_mode: bool,
    pub now_secs: u64,
    pub all_keys: &'a [String],
}

pub fn render_quota_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    entry: &ProviderQuotaEntry,
    ctx: QuotaCardCtx<'_>,
    actions: &mut UsageOverviewActions,
) {
    let is_hidden = live
        .prefs
        .is_quota_provider_hidden(&entry.plugin_id, &entry.provider_id);
    let raw_title = if entry.label.trim().is_empty() {
        entry.provider_id.as_str()
    } else {
        entry.label.as_str()
    };
    let title = mask_account(raw_title, ctx.hide_accounts);
    let (status_dot, tier_label) = match entry.status {
        ProviderQuotaStatus::Ok => entry.quota.as_ref().map_or((Status::Ok, None), |s| {
            quota_snapshot_status_and_tier(s, ctx.hide_accounts)
        }),
        ProviderQuotaStatus::Error => (Status::Error, None),
        _ => return,
    };
    let balance = (entry.status == ProviderQuotaStatus::Ok)
        .then(|| entry.quota.as_ref().and_then(format_quota_balance))
        .flatten();
    let acc_status = (entry.status == ProviderQuotaStatus::Ok)
        .then(|| {
            entry
                .quota
                .as_ref()
                .and_then(|s| s.account_status.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();
    let card_status = if is_hidden { Status::Idle } else { status_dot };

    ui.key(("quota-card", &entry.plugin_id, &entry.provider_id), |ui| {
        surface_card(ui, p)
            .w_fill()
            .min_w(0.0)
            .p(16.0)
            .gap(12.0)
            .hover(|s| s.bg(state_layer_hover(p, false)))
            .when(is_hidden, |c| c.opacity(0.62))
            .justify_between()
            .show(|ui| {
                ui.column().w_fill().min_w(0.0).gap(12.0).show(|ui| {
                    render_quota_card_header(
                        ui,
                        p,
                        live,
                        entry,
                        &title,
                        if is_hidden {
                            p.text_secondary
                        } else {
                            p.text_primary
                        },
                        |ui| {
                            if is_hidden {
                                status_pill(ui, p, Status::Idle, "已隐藏");
                            } else if let Some(bal) = &balance {
                                let neg = entry
                                    .quota
                                    .as_ref()
                                    .and_then(|s| s.balance)
                                    .is_some_and(|b| b < 0.0);
                                label(
                                    ui,
                                    (20.0, 650, 25.0),
                                    if neg { p.error } else { p.text_primary },
                                    bal,
                                )
                                .tabular_nums(true);
                            } else if entry.status == ProviderQuotaStatus::Error {
                                status_pill(ui, p, Status::Error, "查询失败");
                            } else if let Some(acc) = acc_status {
                                status_pill(
                                    ui,
                                    p,
                                    card_status,
                                    mask_account(acc, ctx.hide_accounts),
                                );
                            } else {
                                status_pill(
                                    ui,
                                    p,
                                    card_status,
                                    if card_status == Status::Warn {
                                        "注意余量"
                                    } else {
                                        "正常"
                                    },
                                );
                            }
                        },
                    );
                    match entry.status {
                        ProviderQuotaStatus::Ok => {
                            if let Some(snap) = &entry.quota
                                && !render_quota_card_body(
                                    ui,
                                    p,
                                    snap,
                                    ctx.hide_accounts,
                                    balance.is_some(),
                                    ctx.now_secs,
                                )
                            {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    "当前套餐与账户状态正常",
                                );
                            }
                        }
                        ProviderQuotaStatus::Error => {
                            let err = entry
                                .message
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("查询该供应商额度失败，请稍后重试。");
                            label(ui, type_scale::SUB, p.error, err)
                                .w_fill()
                                .line_clamp(3);
                        }
                        _ => {}
                    }
                });
                ui.column().w_fill().min_w(0.0).gap(10.0).show(|ui| {
                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            if ctx.manage_mode {
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    mono_chip(ui, p, format!("#{}", ctx.idx + 1));
                                    if let Some(tier) = &tier_label {
                                        subtle_pill(ui, p, tier);
                                    }
                                });
                                ui.row().flex_wrap().items_center().gap(4.0).show(|ui| {
                                    for (lbl, disabled, delta) in [
                                        ("上移", ctx.idx == 0, -1isize),
                                        ("下移", ctx.idx + 1 >= ctx.visible_len, 1isize),
                                    ] {
                                        if ui.button(lbl).ghost().disabled(disabled).clicked() {
                                            actions.quota_display_action =
                                                Some(QuotaDisplayAction::Move {
                                                    all_keys: ctx.all_keys.to_vec(),
                                                    key: quota_provider_key(
                                                        &entry.plugin_id,
                                                        &entry.provider_id,
                                                    ),
                                                    delta,
                                                });
                                        }
                                    }
                                    let btn = ui.button(if is_hidden {
                                        "恢复显示"
                                    } else {
                                        "隐藏"
                                    });
                                    if if is_hidden {
                                        btn.outline().clicked()
                                    } else {
                                        btn.ghost().clicked()
                                    } {
                                        actions.quota_display_action =
                                            Some(QuotaDisplayAction::ToggleHide {
                                                plugin_id: entry.plugin_id.clone(),
                                                provider_id: entry.provider_id.clone(),
                                            });
                                    }
                                });
                            } else {
                                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                    dot(ui, p, card_status);
                                    if let Some(tier) = &tier_label {
                                        subtle_pill(ui, p, tier);
                                    } else if let Some(plan) = entry
                                        .quota
                                        .as_ref()
                                        .and_then(|s| s.label.as_deref())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty() && *s != raw_title)
                                    {
                                        subtle_pill(ui, p, mask_account(plan, ctx.hide_accounts));
                                    }
                                    if entry.latency_ms > 0 {
                                        mono_chip(ui, p, format!("{} ms", entry.latency_ms));
                                    }
                                });
                                if ui.button("管理").ghost().clicked() {
                                    actions.quota_setup_action = Some(
                                        QuotaSetupAction::GotoProvider(entry.provider_id.clone()),
                                    );
                                }
                            }
                        });
                });
            });
    });
}

pub fn render_quota_card_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &ProviderQuotaSnapshot,
    hide_accounts: bool,
    show_status_in_meta: bool,
    now_secs: u64,
) -> bool {
    let mut rendered = false;
    if let Some(warn) = snap
        .warning
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        label(ui, type_scale::CAPTION, p.warn, warn).w_fill();
        rendered = true;
    }
    let mut meta = Vec::new();
    if let Some(v) = snap.top_up {
        meta.push(format!(
            "充值 {}",
            format_quota_money(v, snap.currency.as_deref())
        ));
    }
    if let Some(v) = snap.bonus {
        meta.push(format!(
            "赠金 {}",
            format_quota_money(v, snap.currency.as_deref())
        ));
    }
    if show_status_in_meta
        && let Some(s) = snap
            .account_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        meta.push(format!("状态 {}", mask_account(s, hide_accounts)));
    }
    if let Some(e) = snap
        .expires_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta.push(format!("到期 {}", e.replace('T', " ")));
    }
    if !meta.is_empty() {
        label(ui, type_scale::CAPTION, p.text_secondary, meta.join(" · "))
            .w_fill()
            .tabular_nums(true);
        rendered = true;
    }
    for win in &snap.windows {
        rendered = true;
        render_quota_card_window(ui, p, win, snap.unit.as_deref(), now_secs);
    }
    rendered
}

pub fn render_quota_card_window(
    ui: &mut Ui<'_>,
    p: &Palette,
    win: &ProviderQuotaWindow,
    snap_unit: Option<&str>,
    now_secs: u64,
) {
    let ratio = quota_window_ratio(win);
    let (headline, sub_detail) = format_quota_window_compact(win, snap_unit);
    let reset = format_quota_reset_countdown(win, now_secs);
    let pct_color = match ratio {
        Some(r) if r >= 0.95 => p.error,
        Some(r) if r >= 0.80 => p.warn,
        _ => p.text_primary,
    };
    ui.column().w_fill().min_w(0.0).gap(6.0).show(|ui| {
        ui.row()
            .w_fill()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, &win.name)
                    .font_weight(weight(500))
                    .truncate();
                label(ui, type_scale::SUB, pct_color, &headline)
                    .font_weight(weight(650))
                    .tabular_nums(true);
            });
        if let Some(r) = ratio {
            let bar_col = if r >= 0.95 {
                p.error
            } else if r >= 0.80 {
                p.warn
            } else {
                p.primary()
            };
            progress_bar(ui, p, r, bar_col, 6.0);
        }
        if sub_detail.is_some() || reset.is_some() {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(6.0)
                .show(|ui| {
                    if let Some(sub) = &sub_detail {
                        label(ui, type_scale::CAPTION, p.text_secondary, sub).tabular_nums(true);
                    }
                    if let Some(r) = &reset {
                        ui.row()
                            .px(6.0)
                            .py(1.0)
                            .rounded(5.0)
                            .bg(c_alpha(p.surface_container_high(), 0.72))
                            .show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary(), r)
                                    .tabular_nums(true);
                            });
                    }
                });
        }
    });
}

pub fn render_unconfigured_quota_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    entry: &ProviderQuotaEntry,
    hide_accounts: bool,
    actions: &mut UsageOverviewActions,
) {
    let raw_title = if entry.label.trim().is_empty() {
        entry.provider_id.as_str()
    } else {
        entry.label.as_str()
    };
    let title = mask_account(raw_title, hide_accounts);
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
        .filter(|s| !s.is_empty());
    ui.key(
        ("quota-setup-card", &entry.plugin_id, &entry.provider_id),
        |ui| {
            surface_card(ui, p)
                .w_fill()
                .min_w(0.0)
                .p(16.0)
                .gap(12.0)
                .hover(|s| s.bg(state_layer_hover(p, false)))
                .justify_between()
                .show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(10.0).show(|ui| {
                        render_quota_card_header(
                            ui,
                            p,
                            live,
                            entry,
                            &title,
                            p.text_primary,
                            |ui| status_pill(ui, p, Status::Warn, "待配置"),
                        );
                        label(ui, type_scale::SUB, p.text_secondary, hint)
                            .w_fill()
                            .line_clamp(2);
                    });
                    ui.column().w_fill().min_w(0.0).gap(10.0).show(|ui| {
                        hairline_h(ui, p);
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                subtle_pill(ui, p, "管理密钥");
                                if ui.button("去填写管理密钥").outline().clicked() {
                                    actions.quota_setup_action = Some(match quota_pool {
                                        Some(pool) => QuotaSetupAction::OpenPoolDialog {
                                            title: format!("填写管理密钥 · {raw_title}"),
                                            plugin_id: entry.plugin_id.clone(),
                                            pool: pool.to_string(),
                                        },
                                        None => QuotaSetupAction::GotoProvider(
                                            entry.provider_id.clone(),
                                        ),
                                    });
                                }
                            });
                    });
                });
        },
    );
}
