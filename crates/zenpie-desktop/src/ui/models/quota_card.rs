//! Live provider quota & account balance card (`套餐额度与账户余额`) on `模型供应商 -> 密钥与接入`,
//! plus shared quota snapshot window-bar renderer reused by `PageId::Usage`.

use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;
use zenpie_api::{
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
};

use super::keys_tab::KeysTabSnapshot;
use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::state::format_synced_ago;
use crate::ui::usage::{
    format_quota_balance, format_quota_money, format_quota_remaining, format_quota_reset_countdown,
    format_quota_window_detail, primary_quota_max_ratio, quota_window_ratio,
};

#[cfg(test)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct QuotaCardTestProbe {
    pub(super) balance: Option<String>,
    pub(super) tier: Option<String>,
    pub(super) windows: Vec<String>,
}

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_QUOTA_CARD_PROBE: std::cell::RefCell<Option<QuotaCardTestProbe>> = const { std::cell::RefCell::new(None) };
}

pub(super) enum ProviderQuotaCardAction {
    RefreshQuotas,
    OpenQuotaPoolAdd { pool: String, prefixes: Vec<String> },
}

/// Match the most specific [`ProviderQuotaEntry`] for `(plugin_id, active_provider_id)`.
///
/// Prefers an exact `(plugin_id, provider_id)` match; falls back to a plugin-level quota entry
/// only when its `provider_id` does not belong to another sibling variant in the same group.
pub(super) fn resolve_provider_quota_entry<'a>(
    resp: &'a ProviderQuotaResponse,
    plugin_id: &str,
    active_provider_id: &str,
    sibling_provider_ids: &[String],
) -> Option<&'a ProviderQuotaEntry> {
    if let Some(exact) = resp
        .entries
        .iter()
        .find(|e| e.plugin_id == plugin_id && e.provider_id == active_provider_id)
    {
        return Some(exact);
    }
    resp.entries.iter().find(|e| {
        e.plugin_id == plugin_id
            && !sibling_provider_ids
                .iter()
                .any(|sib| sib != active_provider_id && sib == &e.provider_id)
    })
}

/// Evaluate health dot and sanitized tier badge for an `Ok` quota snapshot.
pub(in crate::ui) fn quota_snapshot_status_and_tier(
    snap: &ProviderQuotaSnapshot,
    hide_accounts: bool,
) -> (Status, Option<String>) {
    let max_ratio = primary_quota_max_ratio(snap);
    let warn = snap.healthy == Some(false)
        || snap
            .warning
            .as_deref()
            .is_some_and(|w| !w.trim().is_empty())
        || snap.balance.is_some_and(|b| b < 0.0)
        || max_ratio >= 0.85;
    let st = if warn { Status::Warn } else { Status::Ok };
    let tier = snap
        .tier
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| mask_account(t, hide_accounts));
    (st, tier)
}

/// Shared body renderer for a [`ProviderQuotaSnapshot`]: warning line, balance/expiry metadata,
/// and 5h / 7d / monthly window progress bars with reset countdowns.
pub(in crate::ui) fn render_quota_snapshot_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &ProviderQuotaSnapshot,
    hide_accounts: bool,
    show_status_in_meta: bool,
    now_secs: u64,
) -> bool {
    let mut rendered_any = false;

    if let Some(warn) = snap
        .warning
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        label(ui, type_scale::SUB, p.warn, warn);
        rendered_any = true;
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
    if show_status_in_meta
        && let Some(status) = snap
            .account_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        meta_parts.push(format!("状态 {}", mask_account(status, hide_accounts)));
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
        rendered_any = true;
    }

    for win in &snap.windows {
        rendered_any = true;
        let ratio = quota_window_ratio(win);
        let detail = format_quota_window_detail(win, snap.unit.as_deref());
        let remaining = format_quota_remaining(win, snap.unit.as_deref());
        let reset = format_quota_reset_countdown(win, now_secs);

        let mut numbers_text = detail;
        if let Some(rem) = remaining {
            numbers_text.push_str(&format!(" · {rem}"));
        }

        ui.column().w_fill().gap(6.0).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, &win.name)
                        .font_weight(weight(500));

                    ui.row()
                        .items_center()
                        .flex_wrap()
                        .gap(10.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, &numbers_text)
                                .tabular_nums(true);
                            if let Some(r) = &reset {
                                label(ui, type_scale::CAPTION, p.text_tertiary(), r)
                                    .tabular_nums(true);
                            }
                        });
                });

            if let Some(r) = ratio {
                let bar_color = c(if r >= 0.95 {
                    p.error
                } else if r >= 0.80 {
                    p.warn
                } else {
                    p.primary()
                });
                let track_color = c(p.surface_container_high());
                ui.canvas(Sizing::FILL, 7.0).paint(move |painter| {
                    let (w, h) = painter.size();
                    let radius = h * 0.5;
                    painter.rounded(Rect::new(0.0, 0.0, w, h), radius, track_color);
                    let fill_w = (w * r).clamp(0.0, w);
                    if fill_w > 0.5 {
                        painter.rounded(Rect::new(0.0, 0.0, fill_w.max(h), h), radius, bar_color);
                    }
                });
            }
        });
    }

    rendered_any
}

/// Render the `"套餐额度与账户余额"` card in `模型供应商 -> 密钥与接入` when quota is supported or present.
pub(super) fn render_provider_quota_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &KeysTabSnapshot,
) -> Option<ProviderQuotaCardAction> {
    let entry = snap.quota_entry.as_ref();
    if let Some(e) = entry
        && matches!(e.status, ProviderQuotaStatus::Unsupported)
    {
        #[cfg(test)]
        LAST_QUOTA_CARD_PROBE.with(|slot| *slot.borrow_mut() = None);
        return None;
    }
    if entry.is_none() && !snap.quota_supported {
        #[cfg(test)]
        LAST_QUOTA_CARD_PROBE.with(|slot| *slot.borrow_mut() = None);
        return None;
    }

    let now_secs = zenpie_x::now_unix_secs();
    let mut action = None;

    let (header_dot, tier_badge, status_badge) = match entry {
        Some(e) => match e.status {
            ProviderQuotaStatus::Ok => {
                if let Some(qsnap) = &e.quota {
                    let (st, tier) = quota_snapshot_status_and_tier(qsnap, snap.hide_accounts);
                    let acc_pill = if format_quota_balance(qsnap).is_none() {
                        qsnap
                            .account_status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| (st, mask_account(s, snap.hide_accounts)))
                    } else {
                        None
                    };
                    (Some(st), tier, acc_pill)
                } else {
                    (Some(Status::Ok), None, None)
                }
            }
            ProviderQuotaStatus::Error => (
                Some(Status::Error),
                None,
                Some((Status::Error, "查询失败".into())),
            ),
            ProviderQuotaStatus::Unconfigured => (Some(Status::Idle), None, None),
            ProviderQuotaStatus::Unsupported | _ => return None,
        },
        None => (None, None, None),
    };

    let sync_note = if snap.quotas_loading {
        match snap.quota_fetched_at {
            Some(ts) => format!("{} · 刷新中…", format_synced_ago(Some(ts))),
            None => "正在查询额度…".to_string(),
        }
    } else {
        snap.quota_fetched_at
            .map(|ts| format_synced_ago(Some(ts)))
            .unwrap_or_default()
    };

    #[cfg(test)]
    {
        let probe = QuotaCardTestProbe {
            balance: entry
                .filter(|e| matches!(e.status, ProviderQuotaStatus::Ok))
                .and_then(|e| e.quota.as_ref())
                .and_then(format_quota_balance),
            tier: tier_badge.clone(),
            windows: entry
                .and_then(|e| e.quota.as_ref())
                .map(|q| q.windows.iter().map(|w| w.name.clone()).collect())
                .unwrap_or_default(),
        };
        LAST_QUOTA_CARD_PROBE.with(|slot| *slot.borrow_mut() = Some(probe));
    }

    tonal_section(ui, p).children(|ui| {
        // Card header row
        ui.row()
            .w_fill()
            .px(16.0)
            .py(14.0)
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    if let Some(st) = header_dot {
                        dot(ui, p, st);
                    } else {
                        ui.icon(IconName::Diagram)
                            .size(16.0)
                            .text_color(c(p.accent_text));
                    }
                    label(ui, type_scale::GROUP, p.text_primary, "套餐额度与账户余额");
                    if let Some(tier) = &tier_badge {
                        subtle_pill(ui, p, tier);
                    }
                    if let Some((st, text)) = &status_badge {
                        status_pill(ui, p, *st, text);
                    }
                });

                ui.row()
                    .items_center()
                    .flex_wrap()
                    .gap(10.0)
                    .children(|ui| {
                        if let Some(e) = entry
                            && matches!(e.status, ProviderQuotaStatus::Ok)
                            && let Some(qsnap) = &e.quota
                            && let Some(bal) = format_quota_balance(qsnap)
                        {
                            let bal_color = if qsnap.balance.is_some_and(|b| b < 0.0) {
                                p.error
                            } else {
                                p.text_primary
                            };
                            label(ui, (18.0, 600, 24.0), bal_color, bal)
                                .font_weight(weight(600))
                                .tabular_nums(true);
                        }
                        if !sync_note.is_empty() {
                            label(ui, type_scale::CAPTION, p.text_secondary, &sync_note);
                        }
                        if ui
                            .button(if snap.quotas_loading {
                                "刷新中…"
                            } else {
                                "刷新额度"
                            })
                            .icon(IconName::Refresh)
                            .outline()
                            .disabled(snap.quotas_loading)
                            .clicked()
                        {
                            action = Some(ProviderQuotaCardAction::RefreshQuotas);
                        }
                    });
            });

        hairline_h(ui, p);

        // Card body
        ui.column()
            .w_fill()
            .px(16.0)
            .py(14.0)
            .gap(10.0)
            .children(|ui| match entry {
                Some(e) => match e.status {
                    ProviderQuotaStatus::Ok => {
                        if let Some(qsnap) = &e.quota {
                            let has_balance = format_quota_balance(qsnap).is_some();
                            let rendered = render_quota_snapshot_body(
                                ui,
                                p,
                                qsnap,
                                snap.hide_accounts,
                                has_balance,
                                now_secs,
                            );
                            if !rendered && !has_balance {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "当前套餐与账户状态正常。",
                                );
                            }
                        } else {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前套餐与账户状态正常。",
                            );
                        }
                    }
                    ProviderQuotaStatus::Error => {
                        let err = e
                            .message
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(
                                "查询该供应商额度失败，请检查密钥或稍后点击「刷新额度」重试。",
                            );
                        label(ui, type_scale::SUB, p.error, err);
                    }
                    ProviderQuotaStatus::Unconfigured => {
                        let dedicated_spec = e
                            .quota_pool
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .and_then(|pool| {
                                snap.extra_specs
                                    .iter()
                                    .find(|sp| sp.pool == pool)
                                    .map(|sp| (sp.pool.clone(), sp.prefixes.clone()))
                                    .or_else(|| Some((pool.to_string(), Vec::new())))
                            })
                            .or_else(|| {
                                snap.extra_specs
                                    .iter()
                                    .find(|sp| sp.purpose.as_deref() == Some("quota"))
                                    .map(|sp| (sp.pool.clone(), sp.prefixes.clone()))
                            });
                        let hint = e
                            .message
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(if dedicated_spec.is_some() {
                                "补充余额查询专用密钥后，即可在此实时查看剩余套餐进度与账户余额。"
                            } else {
                                "添加上方 API 密钥后，即可在此实时查看剩余套餐进度与账户余额。"
                            });

                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(12.0)
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, hint);
                                if let Some((pool, prefixes)) = dedicated_spec
                                    && ui.button("填写查询密钥").outline().clicked()
                                {
                                    action = Some(ProviderQuotaCardAction::OpenQuotaPoolAdd {
                                        pool,
                                        prefixes,
                                    });
                                }
                            });
                    }
                    ProviderQuotaStatus::Unsupported | _ => {}
                },
                None => {
                    if snap.quotas_loading {
                        ui.row().items_center().gap(8.0).children(|ui| {
                            ui.spinner().size(13.0);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "正在获取当前供应商的套餐进度与账户余额…",
                            );
                        });
                    } else {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "点击右上角「刷新额度」，即可获取当前供应商的套餐使用进度与账户余额。",
                        );
                    }
                }
            });
    });

    action
}
