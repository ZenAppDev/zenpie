use crate::ui::components::ContainerDynExt;
use crate::ui::usage::resolve_remote_node_label;
use cpui::{Color, Rect, Sizing, Ui};
use cpui_icons::IconName;

use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};
use desktop_model::shell::PageId;
use desktop_model::tokens::Palette;
use desktop_model::tray::{
    TrayEvent, TrayInFlightItem, TrayQuotaItem, TrayRequestItem, TraySnapshot,
    format_compact_tokens,
};
use zenpie_api::RequestPhase;

use super::chrome::PagerAction;
use super::{
    MCP_PER_PAGE, QUOTAS_PER_PAGE, QUOTAS_PER_PAGE_WITH_BANNER, REQUESTS_VISIBLE_COUNT,
    TrayPopoverView, mask_if_hidden, paginate_slice, recent_request_row_height,
};

fn divider(ui: &mut Ui<'_>, p: &Palette, alpha: f32) {
    ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, alpha));
}

fn pill_link(
    ui: &mut Ui<'_>,
    hover_bg: Color,
    fg: u32,
    text: &str,
    (size, h): (f32, Option<f32>),
    icon: Option<IconName>,
    icon_after: bool,
) -> bool {
    let (_, resp) = ui
        .row()
        .when_some(h, |r, v| r.h(v))
        .px(8.0)
        .when(h.is_none(), |r| r.py(2.0))
        .rounded_full()
        .hover(|s| s.bg(hover_bg))
        .items_center()
        .when(icon.is_some(), |r| r.gap(4.0))
        .show_with_response(|ui| {
            if let Some(ic) = icon
                && !icon_after
            {
                ui.icon(ic).size(12.0).text_color(c(fg));
            }
            ui.text(text)
                .text_size(size)
                .font_weight(weight(500))
                .line_height(16.0)
                .text_color(c(fg))
                .truncate();
            if let Some(ic) = icon
                && icon_after
            {
                ui.icon(ic).size(12.0).text_color(c(fg));
            }
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn badge_pill(
    ui: &mut Ui<'_>,
    bg: Color,
    fg: Color,
    text: impl std::fmt::Display,
    (h, px, size, w): (f32, f32, f32, u16),
) {
    ui.row()
        .h(h)
        .px(px)
        .rounded_full()
        .bg(bg)
        .items_center()
        .show(|ui| {
            ui.text(text)
                .text_size(size)
                .font_weight(weight(w))
                .tabular_nums(true)
                .text_color(fg)
                .truncate();
        });
}

fn step_pager(action: PagerAction, page: &mut usize, total_pages: usize) {
    match action {
        PagerAction::Prev if *page > 0 => *page -= 1,
        PagerAction::Next if *page + 1 < total_pages => *page += 1,
        _ => {}
    }
}

fn empty_notice(ui: &mut Ui<'_>, p: &Palette, title: &str, desc: &str) {
    ui.text(title)
        .text_size(13.0)
        .font_weight(weight(500))
        .line_height(18.0)
        .text_color(c(p.text_primary));
    ui.text(desc)
        .text_size(12.0)
        .line_height(16.0)
        .text_color(c(p.text_secondary));
}

impl TrayPopoverView {
    pub(super) fn render_usage_tab(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = self.popup.prefs.hide_accounts;
        let latency_text = snap
            .summary
            .avg_latency_ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "—".into());
        let show_banner = !snap.usage_available;
        let per_page = if show_banner {
            QUOTAS_PER_PAGE_WITH_BANNER
        } else {
            QUOTAS_PER_PAGE
        };
        let ordered =
            self.popup
                .prefs
                .order_and_filter_quota_items_scoped(snap.quotas.clone(), false, |q| {
                    (q.node_id.as_deref(), &q.plugin_id, &q.provider_id)
                });
        let all_hidden = !snap.quotas.is_empty() && ordered.is_empty();
        let (page_quotas, quota_page, total_pages) =
            paginate_slice(&ordered, self.quotas_page, per_page);
        self.quotas_page = quota_page;

        let (mut pager_action, mut refresh_quotas, mut open_plugins, mut open_manage) =
            (PagerAction::None, false, false, false);

        ui.column()
            .w_fill()
            .gap(if show_banner { 6.0 } else { 8.0 })
            .show(|ui| {
                Self::tonal_panel(ui, p).show(|ui| {
                    ui.row().w_fill().items_stretch().show(|ui| {
                        Self::render_kpi_cell(
                            ui,
                            p,
                            "今日请求",
                            &snap.summary.today_requests.to_string(),
                        );
                        ui.column().w(1.0).h_fill().bg(c_alpha(p.hairline, 0.65));
                        Self::render_kpi_cell(
                            ui,
                            p,
                            "今日 Token",
                            &format_compact_tokens(snap.summary.today_tokens),
                        );
                        ui.column().w(1.0).h_fill().bg(c_alpha(p.hairline, 0.65));
                        Self::render_kpi_cell(ui, p, "平均耗时", &latency_text);
                    });
                });

                if show_banner {
                    Self::tonal_panel(ui, p).show(|ui| {
                        ui.row()
                            .w_fill()
                            .px(12.0)
                            .py(7.0)
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                ui.text("安装用量统计插件后可持久化记录今日用量与明细")
                                    .w_fill()
                                    .text_size(11.5)
                                    .line_height(15.0)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                                open_plugins |= pill_link(
                                    ui,
                                    hover_bg,
                                    p.accent_text,
                                    "去安装 →",
                                    (11.5, None),
                                    None,
                                    false,
                                );
                            });
                    });
                }

                ui.row()
                    .w_fill()
                    .h(24.0)
                    .when(!show_banner, |r| r.mt(2.0))
                    .px(2.0)
                    .items_center()
                    .justify_between()
                    .show(|ui| {
                        ui.text("模型供应商额度")
                            .text_size(12.5)
                            .font_weight(weight(600))
                            .line_height(16.0)
                            .text_color(c(p.text_primary))
                            .truncate();
                        ui.row().items_center().gap(6.0).show(|ui| {
                            pager_action = Self::render_pager(ui, p, quota_page, total_pages);
                            open_manage |= pill_link(
                                ui,
                                hover_bg,
                                p.accent_text,
                                "管理 →",
                                (12.0, None),
                                None,
                                false,
                            );
                            refresh_quotas |= pill_link(
                                ui,
                                hover_bg,
                                p.accent_text,
                                if snap.quotas_loading {
                                    "刷新中…"
                                } else {
                                    "刷新"
                                },
                                (12.0, Some(24.0)),
                                Some(IconName::Refresh),
                                false,
                            );
                        });
                    });

                Self::tonal_panel(ui, p).show(|ui| {
                    if ordered.is_empty() {
                        let (t, d) = if snap.quotas_loading {
                            (
                                "正在查询供应商额度…",
                                "点击右侧「刷新」按需获取各模型供应商剩余额度",
                            )
                        } else if all_hidden {
                            (
                                "已隐藏全部供应商额度",
                                if snap.usage_available {
                                    "点击右侧「管理 →」可在用量页恢复显示或调整顺序"
                                } else {
                                    "点击右侧「管理 →」前往模型供应商查看额度与配置"
                                },
                            )
                        } else {
                            (
                                "暂无额度进度数据",
                                "点击右侧「刷新」按需获取各模型供应商剩余额度",
                            )
                        };
                        ui.column()
                            .w_fill()
                            .px(14.0)
                            .py(16.0)
                            .items_center()
                            .gap(4.0)
                            .show(|ui| empty_notice(ui, p, t, d));
                    } else {
                        for (offset, quota) in page_quotas.iter().enumerate() {
                            if offset > 0 {
                                divider(ui, p, 0.65);
                            }
                            Self::render_quota_row(ui, p, quota, hide_accounts);
                        }
                    }
                });
            });

        step_pager(pager_action, &mut self.quotas_page, total_pages);
        if refresh_quotas {
            self.emit(TrayEvent::RefreshQuotas);
        }
        if open_manage {
            let target = if snap.usage_available {
                PageId::Usage
            } else {
                PageId::Providers
            };
            self.emit(TrayEvent::OpenMainWindow(Some(target)));
            self.dismiss(ui);
        } else if open_plugins {
            self.emit(TrayEvent::OpenMainWindow(Some(PageId::Plugins)));
            self.dismiss(ui);
        }
    }

    fn render_kpi_cell(ui: &mut Ui<'_>, p: &Palette, title: &str, value: &str) {
        ui.column()
            .w_fill()
            .h(56.0)
            .px(14.0)
            .py(8.0)
            .justify_center()
            .gap(2.0)
            .show(|ui| {
                ui.text(title)
                    .text_size(11.5)
                    .line_height(15.0)
                    .text_color(c(p.text_secondary))
                    .truncate();
                ui.text(value)
                    .w_fill()
                    .text_size(16.0)
                    .font_weight(weight(600))
                    .line_height(20.0)
                    .tabular_nums(true)
                    .text_color(c(p.text_primary))
                    .truncate();
            });
    }

    fn render_quota_row(ui: &mut Ui<'_>, p: &Palette, quota: &TrayQuotaItem, hide_accounts: bool) {
        let masked_label = mask_if_hidden(&quota.label, hide_accounts);
        let pct = quota.used_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        let fill_hex = if !quota.healthy || pct >= 90.0 {
            p.error
        } else if pct >= 75.0 {
            p.warn
        } else {
            p.accent
        };
        let (track_color, fill_color) = (c(p.surface_container_high), c(fill_hex));

        ui.column()
            .w_fill()
            .min_h(if quota.used_pct.is_some() { 44.0 } else { 36.0 })
            .px(14.0)
            .py(7.0)
            .justify_center()
            .gap(5.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .show(|ui| {
                                ui.text(&masked_label)
                                    .text_size(13.0)
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .truncate();
                                if let Some(node_id) = quota
                                    .node_id
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    let node_label = resolve_remote_node_label(
                                        quota.node_name.as_deref(),
                                        node_id,
                                    );
                                    let masked_node = mask_if_hidden(&node_label, hide_accounts);
                                    badge_pill(
                                        ui,
                                        c(p.surface_container_high),
                                        c(p.text_secondary),
                                        masked_node,
                                        (16.0, 5.0, 10.5, 500),
                                    );
                                }
                                if let Some(hint) = &quota.reset_hint {
                                    ui.text(hint)
                                        .text_size(11.5)
                                        .text_color(c(p.text_tertiary))
                                        .truncate();
                                }
                            });
                        ui.text(&quota.remaining_text)
                            .text_size(12.0)
                            .font_weight(weight(500))
                            .tabular_nums(true)
                            .text_color(c(p.text_secondary))
                            .truncate();
                    });
                if quota.used_pct.is_some() {
                    ui.canvas(Sizing::FILL, 6.0).paint(move |painter| {
                        let (w, h) = painter.size();
                        let r = h * 0.5;
                        painter.rounded(Rect::new(0.0, 0.0, w, h), r, track_color);
                        let fill_w = (w * (pct / 100.0)).clamp(0.0, w);
                        if fill_w > 0.5 {
                            painter.rounded(Rect::new(0.0, 0.0, fill_w.max(h), h), r, fill_color);
                        }
                    });
                }
            });
    }

    pub(super) fn render_requests_tab(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &TraySnapshot,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let live_items = &snap.in_flight[..snap.in_flight.len().min(3)];
        let remaining = REQUESTS_VISIBLE_COUNT.saturating_sub(live_items.len());
        let visible_reqs = &snap.recent_requests[..snap.recent_requests.len().min(remaining)];
        let total_visible = live_items.len() + visible_reqs.len();
        let fill_full = live_items.is_empty() && visible_reqs.len() == REQUESTS_VISIBLE_COUNT;
        let row_h = recent_request_row_height(self.popup.prefs.text_scale);
        let (mut open_requests, mut open_plugins) = (false, false);
        let mut open_trace_id = None;

        ui.column().w_fill().h_fill().gap(6.0).show(|ui| {
            ui.row()
                .w_fill()
                .h(22.0)
                .px(2.0)
                .items_center()
                .justify_between()
                .show(|ui| {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        ui.text("最近请求")
                            .text_size(12.5)
                            .font_weight(weight(600))
                            .line_height(16.0)
                            .text_color(c(p.text_primary))
                            .truncate();
                        if !snap.in_flight.is_empty() {
                            badge_pill(
                                ui,
                                c_alpha(p.primary_container, if p.is_dark() { 0.78 } else { 0.90 }),
                                c(p.on_primary_container),
                                format_args!("进行中 {}", snap.in_flight.len()),
                                (18.0, 6.0, 10.5, 600),
                            );
                        }
                    });
                    open_requests |= pill_link(
                        ui,
                        hover_bg,
                        p.accent_text,
                        "查看全部",
                        (12.0, Some(22.0)),
                        Some(IconName::ChevronRight),
                        true,
                    );
                });

            Self::tonal_panel(ui, p)
                .h_fill()
                .overflow_hidden()
                .show(|ui| {
                    if total_visible == 0 {
                        ui.column()
                            .w_fill()
                            .h_fill()
                            .px(14.0)
                            .items_center()
                            .justify_center()
                            .gap(6.0)
                            .show(|ui| {
                                if !snap.usage_available {
                                    empty_notice(
                                        ui,
                                        p,
                                        "未安装用量与记录插件",
                                        "安装后即可记录历史请求与完整上下文组成",
                                    );
                                    let (_, go_resp) = ui
                                        .row()
                                        .mt(2.0)
                                        .px(10.0)
                                        .py(4.0)
                                        .rounded_full()
                                        .bg(c_alpha(p.primary_container, 0.85))
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .show_with_response(|ui| {
                                            ui.text("前往插件市场 →")
                                                .text_size(12.0)
                                                .font_weight(weight(500))
                                                .text_color(c(p.on_primary_container));
                                        });
                                    pointer_on_hover(ui, &go_resp);
                                    open_plugins |= go_resp.clicked();
                                } else {
                                    empty_notice(
                                        ui,
                                        p,
                                        "暂无请求记录",
                                        "AI 工具经本地网关发起请求后会实时显示在这里",
                                    );
                                }
                            });
                    } else {
                        let mut any = false;
                        for live in live_items {
                            if any {
                                divider(ui, p, 0.55);
                            }
                            any = true;
                            open_requests |= Self::render_inflight_row(ui, p, live, row_h);
                        }
                        for req in visible_reqs {
                            if any {
                                divider(ui, p, 0.55);
                            }
                            any = true;
                            if Self::render_request_row(ui, p, req, row_h, fill_full) {
                                if !req.request_id.trim().is_empty() {
                                    open_trace_id = Some(req.request_id.clone());
                                } else {
                                    open_requests = true;
                                }
                            }
                        }
                    }
                });
        });

        if let Some(req_id) = open_trace_id {
            self.emit(TrayEvent::OpenTraceInMainWindow(req_id));
            self.dismiss(ui);
        } else if open_plugins {
            self.emit(TrayEvent::OpenMainWindow(Some(PageId::Plugins)));
            self.dismiss(ui);
        } else if open_requests {
            self.emit(TrayEvent::OpenMainWindow(Some(PageId::Requests)));
            self.dismiss(ui);
        }
    }

    fn render_inflight_row(
        ui: &mut Ui<'_>,
        p: &Palette,
        live: &TrayInFlightItem,
        row_h: f32,
    ) -> bool {
        let hover_bg = state_layer_hover(p, false);
        let (dot_hex, bg_a, fg_hex) = match live.phase {
            RequestPhase::Thinking => (
                0x8B5CF6,
                if p.is_dark() { 0.24 } else { 0.14 },
                if p.is_dark() { 0xC4B5FD } else { 0x6D28D9 },
            ),
            RequestPhase::ToolCalling | RequestPhase::Cancelled => {
                (p.warn, if p.is_dark() { 0.22 } else { 0.14 }, p.warn)
            }
            RequestPhase::Answering => (p.ok, if p.is_dark() { 0.22 } else { 0.14 }, p.ok),
            _ => (
                p.accent,
                if p.is_dark() { 0.22 } else { 0.14 },
                p.accent_text,
            ),
        };
        let (_, resp) = ui
            .row()
            .w_fill()
            .h(row_h)
            .px(12.0)
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .justify_between()
            .gap(8.0)
            .show_with_response(|ui| {
                ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                    Self::render_status_dot(ui, dot_hex);
                    ui.column().w_fill().gap(1.0).show(|ui| {
                        ui.text(&live.target)
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(600))
                            .line_height(15.0)
                            .text_color(c(p.text_primary))
                            .truncate();
                        ui.text(&live.agent_label)
                            .w_fill()
                            .text_size(11.5)
                            .line_height(14.0)
                            .text_color(c(p.text_secondary))
                            .truncate();
                    });
                });
                badge_pill(
                    ui,
                    c_alpha(dot_hex, bg_a),
                    c(fg_hex),
                    &live.phase_label,
                    (20.0, 8.0, 11.0, 600),
                );
            });
        pointer_on_hover(ui, &resp);
        resp.clicked()
    }

    fn render_request_row(
        ui: &mut Ui<'_>,
        p: &Palette,
        req: &TrayRequestItem,
        row_h: f32,
        fill_height: bool,
    ) -> bool {
        let hover_bg = state_layer_hover(p, false);
        let is_cancelled = req.status == 499 && !req.is_error;
        let tone = if is_cancelled {
            p.warn
        } else if req.is_error {
            p.error
        } else {
            p.ok
        };
        let text_tone = if is_cancelled {
            p.warn
        } else if req.is_error {
            p.error
        } else {
            p.text_primary
        };
        let tool_bg = c_alpha(p.primary_container, if p.is_dark() { 0.72 } else { 0.86 });
        let sub_text = match &req.tokens_label {
            Some(tok) => format!("{} · {tok}", req.agent_label),
            None => req.agent_label.clone(),
        };

        let (_, resp) = ui
            .row()
            .w_fill()
            .when(fill_height, |r| r.h_fill())
            .when(!fill_height, |r| r.h(row_h))
            .px(12.0)
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .justify_between()
            .gap(8.0)
            .show_with_response(|ui| {
                ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                    Self::render_status_dot(ui, tone);
                    ui.column().w_fill().gap(1.0).show(|ui| {
                        ui.row().w_fill().items_center().gap(5.0).show(|ui| {
                            ui.text(&req.target)
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .line_height(15.0)
                                .text_color(c(text_tone))
                                .truncate();
                            if req.tool_call_count > 0 {
                                badge_pill(
                                    ui,
                                    tool_bg,
                                    c(p.on_primary_container),
                                    format_args!("工具 ×{}", req.tool_call_count),
                                    (16.0, 5.0, 10.5, 500),
                                );
                            }
                        });
                        ui.text(&sub_text)
                            .w_fill()
                            .text_size(11.5)
                            .line_height(14.0)
                            .text_color(c(p.text_secondary))
                            .truncate();
                    });
                });
                ui.column().items_end().gap(1.0).show(|ui| {
                    ui.text(if is_cancelled {
                        "已取消"
                    } else {
                        req.latency_label.as_str()
                    })
                    .text_size(12.0)
                    .font_weight(weight(500))
                    .line_height(15.0)
                    .tabular_nums(true)
                    .text_color(c(text_tone))
                    .truncate();
                    ui.text(&req.time_label)
                        .text_size(11.0)
                        .line_height(14.0)
                        .tabular_nums(true)
                        .text_color(c(p.text_tertiary))
                        .truncate();
                });
            });
        pointer_on_hover(ui, &resp);
        resp.clicked()
    }

    pub(super) fn render_tools_tab(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let hover_bg = state_layer_hover(p, false);
        let (page_servers, mcp_page, total_pages) =
            paginate_slice(&snap.mcp_servers, self.mcp_page, MCP_PER_PAGE);
        self.mcp_page = mcp_page;
        let mut pager_action = PagerAction::None;
        let mut open_page = None;

        Self::tonal_panel(ui, p).show(|ui| {
            if snap.summary.mcp_enabled {
                ui.column().w_fill().px(14.0).py(11.0).gap(7.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .show(|ui| {
                            ui.row().items_center().gap(7.0).show(|ui| {
                                ui.icon(IconName::Globe)
                                    .size(14.0)
                                    .text_color(c(p.accent_text));
                                ui.text("MCPs")
                                    .text_size(13.0)
                                    .font_weight(weight(600))
                                    .text_color(c(p.text_primary))
                                    .truncate();
                                ui.text(format_args!("已启用 · {} 项", snap.mcp_servers.len()))
                                    .text_size(12.0)
                                    .tabular_nums(true)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                            ui.row().items_center().gap(6.0).show(|ui| {
                                pager_action = Self::render_pager(ui, p, mcp_page, total_pages);
                                if pill_link(
                                    ui,
                                    hover_bg,
                                    p.accent_text,
                                    "管理 →",
                                    (12.0, None),
                                    None,
                                    false,
                                ) {
                                    open_page = Some(PageId::Mcp);
                                }
                            });
                        });
                    if snap.mcp_servers.is_empty() {
                        ui.text("暂未启用任何 MCPs 或工具插件")
                            .text_size(12.0)
                            .text_color(c(p.text_tertiary));
                    } else {
                        for srv in page_servers {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.row().w_fill().min_w(0.0).items_center().gap(6.0).show(
                                        |ui| {
                                            Self::render_status_dot(ui, p.ok);
                                            ui.text(&srv.label)
                                                .w_fill()
                                                .text_size(12.5)
                                                .text_color(c(p.text_primary))
                                                .truncate();
                                        },
                                    );
                                    ui.row().max_w(160.0).show(|ui| {
                                        ui.text(srv.display_tag())
                                            .text_size(11.5)
                                            .text_color(c(p.text_tertiary))
                                            .truncate();
                                    });
                                });
                        }
                    }
                });
            }

            if snap.summary.skills_enabled {
                if snap.summary.mcp_enabled {
                    divider(ui, p, 0.65);
                }
                ui.row()
                    .w_fill()
                    .px(14.0)
                    .py(12.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.row().items_center().gap(7.0).show(|ui| {
                            ui.icon(IconName::FileMarkdown)
                                .size(14.0)
                                .text_color(c(p.accent_text));
                            ui.column().gap(1.0).show(|ui| {
                                ui.text("技能库")
                                    .text_size(13.0)
                                    .font_weight(weight(600))
                                    .text_color(c(p.text_primary))
                                    .truncate();
                                ui.text(format_args!("已启用 · {} 项本地技能", snap.skills_count))
                                    .text_size(12.0)
                                    .tabular_nums(true)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                        });
                        if pill_link(
                            ui,
                            hover_bg,
                            p.accent_text,
                            "管理 →",
                            (12.0, None),
                            None,
                            false,
                        ) {
                            open_page = Some(PageId::Skills);
                        }
                    });
            }
        });

        step_pager(pager_action, &mut self.mcp_page, total_pages);
        if let Some(page) = open_page {
            self.emit(TrayEvent::OpenMainWindow(Some(page)));
            self.dismiss(ui);
        }
    }
}
