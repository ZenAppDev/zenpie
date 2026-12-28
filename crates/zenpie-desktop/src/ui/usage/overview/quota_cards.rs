use super::{QuotaDisplayAction, QuotaSetupAction, UsageOverviewActions, compute_usage_grid_cols};
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, empty_state_card, hairline_h, label, mask_account, mono_chip,
    pointer_on_hover, progress_bar, section_heading, state_layer_hover, status_pill, subtle_pill,
    surface_card, weight,
};
use crate::ui::state::{LiveMatrix, format_synced_ago};
use crate::ui::svg_icon::plugin_icon_badge;
use crate::ui::usage::{
    actionable_unconfigured_quotas, format_quota_balance, format_quota_expiry_date,
    format_quota_money, format_quota_number, format_quota_remaining, format_quota_reset_countdown,
    format_quota_window_detail, primary_quota_max_ratio, quota_window_ratio,
    resolve_remote_node_label, visible_quota_entries,
};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::pages::Status;
use desktop_model::plugins::resolve_plugin_icon_svg;
use desktop_model::prefs::scoped_quota_provider_key;
use desktop_model::shell::PageId;
use desktop_model::tokens::{Palette, size, type_scale};
use zenpie_api::{
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
    ProviderQuotaWindow, RemoteQuotaNodeStatus,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaSourceOption {
    pub node_id: String,
    pub label: String,
    pub count: usize,
    pub reachable: Option<bool>,
}

pub fn has_remote_quota_sources(resp: &ProviderQuotaResponse) -> bool {
    !resp.remote_nodes.is_empty() || resp.entries.iter().any(|e| e.node_id.is_some())
}

pub fn collect_remote_quota_sources(
    resp: &ProviderQuotaResponse,
    counted_entries: &[&ProviderQuotaEntry],
) -> Vec<QuotaSourceOption> {
    let mut out: Vec<QuotaSourceOption> = Vec::new();
    for rn in &resp.remote_nodes {
        let nid = rn.node_id.trim();
        if nid.is_empty() || out.iter().any(|o| o.node_id == nid) {
            continue;
        }
        let count = counted_entries
            .iter()
            .filter(|e| e.node_id.as_deref().map(str::trim) == Some(nid))
            .count();
        out.push(QuotaSourceOption {
            node_id: nid.to_string(),
            label: resolve_remote_node_label(Some(rn.node_name.as_str()), nid),
            count,
            reachable: Some(rn.reachable),
        });
    }
    for entry in &resp.entries {
        let Some(nid) = entry
            .node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|o| o.node_id == nid) {
            continue;
        }
        let count = counted_entries
            .iter()
            .filter(|e| e.node_id.as_deref().map(str::trim) == Some(nid))
            .count();
        out.push(QuotaSourceOption {
            node_id: nid.to_string(),
            label: resolve_remote_node_label(entry.node_name.as_deref(), nid),
            count,
            reachable: None,
        });
    }
    out
}

pub fn normalize_quota_source_filter(
    selected: &str,
    show_source_filter: bool,
    remote_sources: &[QuotaSourceOption],
) -> String {
    if !show_source_filter || selected.is_empty() {
        return String::new();
    }
    if selected == "local" {
        return "local".to_string();
    }
    if remote_sources.iter().any(|s| s.node_id == selected) {
        selected.to_string()
    } else {
        String::new()
    }
}

pub fn matches_quota_source_filter(entry_node_id: Option<&str>, filter: &str) -> bool {
    let trimmed = entry_node_id.map(str::trim).filter(|s| !s.is_empty());
    match filter {
        "" => true,
        "local" => trimmed.is_none(),
        target => trimmed == Some(target),
    }
}

pub fn matches_remote_node_filter(remote_node_id: &str, filter: &str) -> bool {
    match filter {
        "" => true,
        "local" => false,
        target => remote_node_id.trim() == target,
    }
}

pub fn compute_filtered_move_deltas(
    all_keys: &[String],
    visible_keys: &[String],
    visible_idx: usize,
) -> (Option<isize>, Option<isize>) {
    let Some(cur_key) = visible_keys.get(visible_idx) else {
        return (None, None);
    };
    let Some(cur_pos) = all_keys
        .iter()
        .position(|k| k.eq_ignore_ascii_case(cur_key))
    else {
        return (None, None);
    };
    let up_delta = visible_idx
        .checked_sub(1)
        .and_then(|pi| visible_keys.get(pi))
        .and_then(|pk| all_keys.iter().position(|k| k.eq_ignore_ascii_case(pk)))
        .map(|prev_pos| prev_pos as isize - cur_pos as isize);
    let down_delta = visible_keys
        .get(visible_idx + 1)
        .and_then(|nk| all_keys.iter().position(|k| k.eq_ignore_ascii_case(nk)))
        .map(|next_pos| next_pos as isize - cur_pos as isize);
    (up_delta, down_delta)
}

fn render_source_filter_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    active: bool,
    reachable: Option<bool>,
) -> bool {
    let hover_bg = state_layer_hover(p, active);
    let (_, resp) = ui
        .row()
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .items_center()
        .when(active, |r| {
            r.bg(c(p.primary_container)).border(
                1.0,
                c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.24 }),
            )
        })
        .when(!active, |r| {
            r.bg(c(p.elevated))
                .border(1.0, c(p.hairline))
                .hover(|s| s.bg(hover_bg))
        })
        .show_with_response(|ui| {
            if let Some(ok) = reachable {
                let dot_col = if ok { p.ok } else { p.error };
                ui.row().size(6.0, 6.0).rounded_full().bg(c(dot_col));
            }
            label(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container
                } else {
                    p.text_secondary
                },
                text,
            )
            .font_weight(weight(if active { 600 } else { 500 }))
            .tabular_nums(true)
            .truncate();
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_unreachable_remote_nodes_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    nodes: &[&RemoteQuotaNodeStatus],
    hide_accounts: bool,
    loading: bool,
    actions: &mut UsageOverviewActions,
) {
    surface_card(ui, p)
        .px(16.0)
        .py(12.0)
        .border(1.0, c_alpha(p.warn, if p.is_dark() { 0.36 } else { 0.28 }))
        .show(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(6.0).show(|ui| {
                        for node in nodes {
                            let raw_name = resolve_remote_node_label(
                                Some(node.node_name.as_str()),
                                &node.node_id,
                            );
                            let masked_name = mask_account(&raw_name, hide_accounts);
                            let err = node
                                .error
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("远程节点不可达");
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.icon(IconName::Warning).size(14.0).text_color(c(p.warn));
                                    subtle_pill(ui, p, &masked_name);
                                    label(ui, type_scale::SUB, p.text_secondary, err)
                                        .w_fill()
                                        .line_clamp(2);
                                });
                        }
                    });
                    if ui.button("重试").outline().disabled(loading).clicked() {
                        actions.refresh_quotas = true;
                    }
                });
        });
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
                    "正在自动向已配置的模型供应商拉取套餐使用进度与账户余额…",
                );
            });
        });
        return;
    };

    let ordered_all =
        live.prefs
            .order_and_filter_quota_items_scoped(visible_quota_entries(resp), true, |e| {
                (e.node_id.as_deref(), &e.plugin_id, &e.provider_id)
            });
    let hidden_count = ordered_all
        .iter()
        .filter(|e| {
            live.prefs.is_quota_provider_hidden_scoped(
                e.node_id.as_deref(),
                &e.plugin_id,
                &e.provider_id,
            )
        })
        .count();
    let ordered_len = ordered_all.len();
    let unconfigured = actionable_unconfigured_quotas(resp, &live.keypools);
    let has_unreachable_remote = resp.remote_nodes.iter().any(|n| !n.reachable);
    if ordered_len == 0 && unconfigured.is_empty() && !has_unreachable_remote {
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
            .map(|e| scoped_quota_provider_key(e.node_id.as_deref(), &e.plugin_id, &e.provider_id))
            .collect()
    } else {
        vec![]
    };
    let base_visible: Vec<&ProviderQuotaEntry> = if manage_mode {
        ordered_all.clone()
    } else {
        ordered_all
            .iter()
            .copied()
            .filter(|e| {
                !live.prefs.is_quota_provider_hidden_scoped(
                    e.node_id.as_deref(),
                    &e.plugin_id,
                    &e.provider_id,
                )
            })
            .collect()
    };

    let show_source_filter = live.active_workspace.is_local() && has_remote_quota_sources(resp);
    let remote_sources = if show_source_filter {
        collect_remote_quota_sources(resp, &base_visible)
    } else {
        Vec::new()
    };
    let raw_source_filter = ui.local("usage-quota-source-filter", String::new);
    let mut source_filter =
        normalize_quota_source_filter(&raw_source_filter, show_source_filter, &remote_sources);

    let total_count = base_visible.len();
    let local_count = base_visible.iter().filter(|e| e.node_id.is_none()).count();
    let visible: Vec<&ProviderQuotaEntry> = base_visible
        .into_iter()
        .filter(|e| matches_quota_source_filter(e.node_id.as_deref(), &source_filter))
        .collect();
    let visible_keys: Vec<String> = if manage_mode {
        visible
            .iter()
            .map(|e| scoped_quota_provider_key(e.node_id.as_deref(), &e.plugin_id, &e.provider_id))
            .collect()
    } else {
        vec![]
    };
    let filtered_unconfigured: Vec<&ProviderQuotaEntry> =
        if matches_quota_source_filter(None, &source_filter) {
            unconfigured
        } else {
            vec![]
        };
    let hidden_in_source = ordered_all
        .iter()
        .filter(|e| {
            matches_quota_source_filter(e.node_id.as_deref(), &source_filter)
                && live.prefs.is_quota_provider_hidden_scoped(
                    e.node_id.as_deref(),
                    &e.plugin_id,
                    &e.provider_id,
                )
        })
        .count();
    let unreachable_nodes: Vec<&RemoteQuotaNodeStatus> = resp
        .remote_nodes
        .iter()
        .filter(|n| !n.reachable && matches_remote_node_filter(&n.node_id, &source_filter))
        .collect();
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
        if show_source_filter {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .show(|ui| {
                    if render_source_filter_pill(
                        ui,
                        p,
                        &format!("全部 ({total_count})"),
                        source_filter.is_empty(),
                        None,
                    ) {
                        source_filter.clear();
                    }
                    if render_source_filter_pill(
                        ui,
                        p,
                        &format!("本机 ({local_count})"),
                        source_filter == "local",
                        None,
                    ) {
                        source_filter = "local".into();
                    }
                    for src in &remote_sources {
                        let masked = mask_account(&src.label, hide_accounts);
                        if render_source_filter_pill(
                            ui,
                            p,
                            &format!("{masked} ({})", src.count),
                            source_filter == src.node_id,
                            src.reachable,
                        ) {
                            source_filter = src.node_id.clone();
                        }
                    }
                });
        }
        if !unreachable_nodes.is_empty() {
            render_unreachable_remote_nodes_strip(
                ui,
                p,
                &unreachable_nodes,
                hide_accounts,
                live.provider_quotas_loading,
                actions,
            );
        }
        if !manage_mode && visible.is_empty() && hidden_in_source > 0 {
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
                                "已隐藏 {hidden_in_source} 个供应商额度卡片（主窗口与托盘小窗同步生效）"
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
        if !visible.is_empty() || !filtered_unconfigured.is_empty() {
            ui.grid_cols(cols)
                .w_fill()
                .gap(size::GRID_GAP)
                .items_stretch()
                .show(|ui| {
                    for (idx, entry) in visible.into_iter().enumerate() {
                        let (up_delta, down_delta) = if manage_mode {
                            compute_filtered_move_deltas(&all_keys, &visible_keys, idx)
                        } else {
                            (None, None)
                        };
                        render_quota_card(
                            ui,
                            p,
                            live,
                            entry,
                            QuotaCardCtx {
                                idx,
                                up_delta,
                                down_delta,
                                hide_accounts,
                                manage_mode,
                                now_secs,
                                all_keys: &all_keys,
                            },
                            actions,
                        );
                    }
                    for entry in filtered_unconfigured {
                        render_unconfigured_quota_card(ui, p, live, entry, hide_accounts, actions);
                    }
                });
        } else if unreachable_nodes.is_empty() && hidden_in_source == 0 {
            surface_card(ui, p).px(16.0).py(14.0).show(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前来源暂无可显示的供应商额度。",
                );
            });
        }
    });

    if source_filter != raw_source_filter {
        ui.local_mut("usage-quota-source-filter", String::new, |s| {
            *s = source_filter
        });
    }
}

fn is_noise_account_status(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "" | "active" | "healthy" | "ok" | "normal" | "enabled" | "valid" | "正常" | "已启用"
    )
}

fn humanize_quota_tier(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "go" => "Go".into(),
        "starter" => "Starter".into(),
        "pro" => "Pro".into(),
        "plus" => "Plus".into(),
        "max" => "Max".into(),
        "team" => "Team".into(),
        "enterprise" => "Enterprise".into(),
        "free" => "Free".into(),
        _ => trimmed.to_string(),
    }
}

fn build_quota_subtitle(
    entry: &ProviderQuotaEntry,
    raw_title: &str,
    hide_accounts: bool,
) -> String {
    let mut parts = Vec::new();
    if let Some(snap) = entry.quota.as_ref() {
        let tier = snap
            .tier
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(raw_title))
            .map(|t| mask_account(&humanize_quota_tier(t), hide_accounts));
        if let Some(t) = tier {
            parts.push(t);
        } else if let Some(plan) = snap
            .plan
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(raw_title))
        {
            parts.push(mask_account(&humanize_quota_tier(plan), hide_accounts));
        }
        if let Some(acc) = snap
            .account_status
            .as_deref()
            .map(str::trim)
            .filter(|s| !is_noise_account_status(s))
        {
            parts.push(mask_account(acc, hide_accounts));
        }
        if let Some(exp) = snap
            .expires_at
            .as_deref()
            .and_then(format_quota_expiry_date)
        {
            parts.push(exp);
        }
    }
    if parts.is_empty() {
        entry.provider_id.clone()
    } else {
        parts.join(" · ")
    }
}

struct QuotaHeaderText<'a> {
    title: &'a str,
    subtitle: &'a str,
    title_color: u32,
    node_badge: Option<&'a str>,
}

#[inline(never)]
fn render_quota_card_header_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    entry: &ProviderQuotaEntry,
    header: QuotaHeaderText<'_>,
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    let icon_svg = resolve_plugin_icon_svg(
        &entry.plugin_id,
        live.local_plugins.as_ref(),
        live.remote_catalog.as_ref(),
    );
    ui.row()
        .w_fill()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(10.0)
        .show(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .show(|ui| {
                    plugin_icon_badge(ui, p, icon_svg, IconName::Cpu, 24.0);
                    ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                        if let Some(node_badge) = header.node_badge {
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(6.0)
                                .show(|ui| {
                                    label(ui, type_scale::GROUP, header.title_color, header.title)
                                        .truncate();
                                    subtle_pill(ui, p, node_badge);
                                });
                        } else {
                            label(ui, type_scale::GROUP, header.title_color, header.title)
                                .w_fill()
                                .truncate();
                        }
                        label(ui, type_scale::CAPTION, p.text_tertiary, header.subtitle)
                            .w_fill()
                            .tabular_nums(true)
                            .truncate();
                    });
                });
            ui.row().items_center().gap(4.0).show(|ui| right(ui));
        });
}

fn render_quota_card_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    entry: &ProviderQuotaEntry,
    header: QuotaHeaderText<'_>,
    mut right: impl FnMut(&mut Ui<'_>),
) {
    render_quota_card_header_dyn(ui, p, live, entry, header, &mut right);
}

pub struct QuotaCardCtx<'a> {
    pub idx: usize,
    pub up_delta: Option<isize>,
    pub down_delta: Option<isize>,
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
    let is_hidden = live.prefs.is_quota_provider_hidden_scoped(
        entry.node_id.as_deref(),
        &entry.plugin_id,
        &entry.provider_id,
    );
    let raw_title = if entry.label.trim().is_empty() {
        entry.provider_id.as_str()
    } else {
        entry.label.as_str()
    };
    let title = mask_account(raw_title, ctx.hide_accounts);
    let subtitle = build_quota_subtitle(entry, raw_title, ctx.hide_accounts);
    let remote_node_id = entry
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let remote_node_label = remote_node_id.map(|nid| {
        let raw_node = resolve_remote_node_label(entry.node_name.as_deref(), nid);
        mask_account(&raw_node, ctx.hide_accounts)
    });
    let (_, tier_label) = match entry.status {
        ProviderQuotaStatus::Ok => entry.quota.as_ref().map_or((Status::Ok, None), |s| {
            quota_snapshot_status_and_tier(s, ctx.hide_accounts)
        }),
        ProviderQuotaStatus::Error => (Status::Error, None),
        _ => return,
    };
    let balance = (entry.status == ProviderQuotaStatus::Ok)
        .then(|| entry.quota.as_ref().and_then(format_quota_balance))
        .flatten();
    let is_refreshing = live.provider_quotas_loading
        || live.provider_quotas_refreshing.contains(&(
            entry.node_id.clone(),
            entry.plugin_id.clone(),
            entry.provider_id.clone(),
        ));

    ui.key(
        (
            "quota-card",
            entry.node_id.as_deref().unwrap_or("local"),
            &entry.plugin_id,
            &entry.provider_id,
        ),
        |ui| {
            surface_card(ui, p)
                .w_fill()
                .h_fill()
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
                            QuotaHeaderText {
                                title: &title,
                                subtitle: &subtitle,
                                title_color: if is_hidden {
                                    p.text_secondary
                                } else {
                                    p.text_primary
                                },
                                node_badge: remote_node_label.as_deref(),
                            },
                            |ui| {
                                if is_hidden {
                                    status_pill(ui, p, Status::Idle, "已隐藏");
                                } else if entry.status == ProviderQuotaStatus::Error {
                                    status_pill(ui, p, Status::Error, "查询失败");
                                }
                                if !ctx.manage_mode {
                                    if is_refreshing {
                                        ui.row().size(28.0, 28.0).center().show(|ui| {
                                            ui.spinner().size(13.0);
                                        });
                                    } else {
                                        let refresh_tip = match remote_node_label.as_deref() {
                                            Some(node_label) => {
                                                format!("单独刷新「{node_label}」该供应商额度")
                                            }
                                            None => "单独刷新该供应商额度".into(),
                                        };
                                        if ui
                                            .button("刷新")
                                            .icon(IconName::Refresh)
                                            .ghost()
                                            .icon_only()
                                            .tooltip(refresh_tip)
                                            .clicked()
                                        {
                                            actions.refresh_single_quota = Some((
                                                entry.node_id.clone(),
                                                entry.plugin_id.clone(),
                                                entry.provider_id.clone(),
                                            ));
                                        }
                                    }
                                    if let Some(nid) = remote_node_id {
                                        let node_label =
                                            remote_node_label.as_deref().unwrap_or(nid);
                                        let manageable = live
                                            .workspace_servers
                                            .iter()
                                            .any(|s| s.id == nid && s.manageable);
                                        let settings_tip = if manageable {
                                            format!("切换到「{node_label}」管理该供应商")
                                        } else {
                                            format!("查看「{node_label}」远程节点详情")
                                        };
                                        if ui
                                            .button("管理")
                                            .icon(IconName::Settings)
                                            .ghost()
                                            .icon_only()
                                            .tooltip(settings_tip)
                                            .clicked()
                                        {
                                            actions.quota_setup_action = Some(if manageable {
                                                QuotaSetupAction::SwitchRemoteProvider {
                                                    node_id: nid.to_string(),
                                                    provider_id: entry.provider_id.clone(),
                                                }
                                            } else {
                                                QuotaSetupAction::GotoProvider(format!(
                                                    "peer::{nid}"
                                                ))
                                            });
                                        }
                                    } else if ui
                                        .button("管理")
                                        .icon(IconName::Settings)
                                        .ghost()
                                        .icon_only()
                                        .tooltip("前往模型供应商管理")
                                        .clicked()
                                    {
                                        actions.quota_setup_action =
                                            Some(QuotaSetupAction::GotoProvider(
                                                entry.provider_id.clone(),
                                            ));
                                    }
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
                                        balance.as_deref(),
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
                    if ctx.manage_mode {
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
                                    ui.row().items_center().gap(6.0).show(|ui| {
                                        mono_chip(ui, p, format!("#{}", ctx.idx + 1));
                                        if let Some(tier) = &tier_label {
                                            subtle_pill(ui, p, tier);
                                        }
                                    });
                                    ui.row().flex_wrap().items_center().gap(4.0).show(|ui| {
                                        for (lbl, delta_opt) in
                                            [("上移", ctx.up_delta), ("下移", ctx.down_delta)]
                                        {
                                            if ui
                                                .button(lbl)
                                                .ghost()
                                                .disabled(delta_opt.is_none())
                                                .clicked()
                                                && let Some(delta) = delta_opt
                                            {
                                                actions.quota_display_action =
                                                    Some(QuotaDisplayAction::Move {
                                                        all_keys: ctx.all_keys.to_vec(),
                                                        key: scoped_quota_provider_key(
                                                            entry.node_id.as_deref(),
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
                                                    node_id: entry.node_id.clone(),
                                                    plugin_id: entry.plugin_id.clone(),
                                                    provider_id: entry.provider_id.clone(),
                                                });
                                        }
                                    });
                                });
                        });
                    }
                });
        },
    );
}

pub fn render_quota_card_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &ProviderQuotaSnapshot,
    balance: Option<&str>,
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
    let mut wallet_parts = Vec::new();
    if let Some(v) = snap.top_up {
        wallet_parts.push(format!(
            "充值 {}",
            format_quota_money(v, snap.currency.as_deref())
        ));
    }
    if let Some(v) = snap.bonus {
        wallet_parts.push(format!(
            "赠金 {}",
            format_quota_money(v, snap.currency.as_deref())
        ));
    }
    if let Some(bal) = balance {
        let neg = snap.balance.is_some_and(|b| b < 0.0);
        ui.row()
            .w_fill()
            .items_baseline()
            .justify_between()
            .flex_wrap()
            .gap(8.0)
            .show(|ui| {
                label(
                    ui,
                    (20.0, 650, 26.0),
                    if neg { p.error } else { p.text_primary },
                    bal,
                )
                .tabular_nums(true);
                if !wallet_parts.is_empty() {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        wallet_parts.join(" · "),
                    )
                    .tabular_nums(true);
                }
            });
        rendered = true;
    } else if !wallet_parts.is_empty() {
        label(
            ui,
            type_scale::CAPTION,
            p.text_secondary,
            wallet_parts.join(" · "),
        )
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
                        label(ui, type_scale::CAPTION, p.text_tertiary(), r).tabular_nums(true);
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
                .h_fill()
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
                            QuotaHeaderText {
                                title: &title,
                                subtitle: &entry.provider_id,
                                title_color: p.text_primary,
                                node_badge: None,
                            },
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

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_model::prefs::DesktopPrefs;

    fn sample_entry(
        node_id: Option<&str>,
        node_name: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
    ) -> ProviderQuotaEntry {
        ProviderQuotaEntry {
            plugin_id: plugin_id.into(),
            provider_id: provider_id.into(),
            label: provider_id.into(),
            status: ProviderQuotaStatus::Ok,
            node_id: node_id.map(str::to_string),
            node_name: node_name.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn has_remote_quota_sources_detects_nodes_or_remote_entries() {
        let local_only = ProviderQuotaResponse {
            fetched_at: 1,
            entries: vec![sample_entry(None, None, "p1", "openai")],
            remote_nodes: vec![],
        };
        assert!(!has_remote_quota_sources(&local_only));

        let with_node_status = ProviderQuotaResponse {
            fetched_at: 1,
            entries: vec![],
            remote_nodes: vec![RemoteQuotaNodeStatus {
                node_id: "hk".into(),
                node_name: "香港节点".into(),
                reachable: false,
                fetched_at: 1,
                error: Some("timeout".into()),
                ..Default::default()
            }],
        };
        assert!(has_remote_quota_sources(&with_node_status));

        let with_remote_entry = ProviderQuotaResponse {
            fetched_at: 1,
            entries: vec![sample_entry(Some("us"), Some("美西"), "p1", "openai")],
            remote_nodes: vec![],
        };
        assert!(has_remote_quota_sources(&with_remote_entry));
    }

    #[test]
    fn source_filter_collect_normalize_and_matching() {
        let resp = ProviderQuotaResponse {
            fetched_at: 10,
            entries: vec![
                sample_entry(None, None, "p1", "openai"),
                sample_entry(Some("hk"), Some("香港节点"), "p1", "openai"),
                sample_entry(Some("hk"), Some("香港节点"), "p2", "claude"),
                sample_entry(Some("sg"), Some("  "), "p1", "gemini"),
            ],
            remote_nodes: vec![
                RemoteQuotaNodeStatus {
                    node_id: "hk".into(),
                    node_name: " 香港节点 ".into(),
                    reachable: true,
                    fetched_at: 10,
                    error: None,
                    ..Default::default()
                },
                RemoteQuotaNodeStatus {
                    node_id: "jp".into(),
                    node_name: "".into(),
                    reachable: false,
                    fetched_at: 10,
                    error: Some("connection refused".into()),
                    ..Default::default()
                },
            ],
        };

        let all_refs: Vec<&ProviderQuotaEntry> = resp.entries.iter().collect();
        let sources = collect_remote_quota_sources(&resp, &all_refs);
        assert_eq!(
            sources,
            vec![
                QuotaSourceOption {
                    node_id: "hk".into(),
                    label: "香港节点".into(),
                    count: 2,
                    reachable: Some(true),
                },
                QuotaSourceOption {
                    node_id: "jp".into(),
                    label: "jp".into(),
                    count: 0,
                    reachable: Some(false),
                },
                QuotaSourceOption {
                    node_id: "sg".into(),
                    label: "sg".into(),
                    count: 1,
                    reachable: None,
                },
            ]
        );

        assert_eq!(normalize_quota_source_filter("", true, &sources), "");
        assert_eq!(
            normalize_quota_source_filter("local", true, &sources),
            "local"
        );
        assert_eq!(normalize_quota_source_filter("hk", true, &sources), "hk");
        assert_eq!(
            normalize_quota_source_filter("gone-node", true, &sources),
            ""
        );
        assert_eq!(normalize_quota_source_filter("hk", false, &sources), "");

        assert!(matches_quota_source_filter(None, ""));
        assert!(matches_quota_source_filter(Some("hk"), ""));
        assert!(matches_quota_source_filter(None, "local"));
        assert!(!matches_quota_source_filter(Some("hk"), "local"));
        assert!(!matches_quota_source_filter(None, "hk"));
        assert!(matches_quota_source_filter(Some("hk"), "hk"));
        assert!(!matches_quota_source_filter(Some("jp"), "hk"));

        assert!(matches_remote_node_filter("jp", ""));
        assert!(!matches_remote_node_filter("jp", "local"));
        assert!(matches_remote_node_filter("jp", "jp"));
        assert!(!matches_remote_node_filter("jp", "hk"));
    }

    #[test]
    fn filtered_move_deltas_preserve_global_order() {
        let all_keys = vec![
            "p1/local-a".to_string(),
            "peer:hk/p1/openai".to_string(),
            "p2/local-b".to_string(),
            "peer:hk/p2/claude".to_string(),
        ];
        let hk_visible = vec![
            "peer:hk/p1/openai".to_string(),
            "peer:hk/p2/claude".to_string(),
        ];

        assert_eq!(
            compute_filtered_move_deltas(&all_keys, &hk_visible, 0),
            (None, Some(2))
        );
        assert_eq!(
            compute_filtered_move_deltas(&all_keys, &hk_visible, 1),
            (Some(-2), None)
        );

        let mut prefs = DesktopPrefs::default();
        assert!(prefs.move_quota_provider(&all_keys, "peer:hk/p2/claude", -2));
        assert_eq!(
            prefs.quota_provider_order,
            vec![
                "p1/local-a",
                "peer:hk/p2/claude",
                "peer:hk/p1/openai",
                "p2/local-b",
            ]
        );
    }
}
