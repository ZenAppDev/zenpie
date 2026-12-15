//! `用量`, `请求记录`, and conditional `工具与技能` tabs inside [`TrayPopoverView`].

use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;

use crate::shell::PageId;
use crate::tokens::Palette;
use crate::tray::{
    TrayEvent, TrayInFlightItem, TrayQuotaItem, TrayRequestItem, TraySnapshot,
    format_compact_tokens,
};
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};
use zenpie_api::RequestPhase;

use super::chrome::PagerAction;
use super::{
    MCP_PER_PAGE, QUOTAS_PER_PAGE, QUOTAS_PER_PAGE_WITH_BANNER, REQUESTS_VISIBLE_COUNT,
    TrayPopoverView, mask_if_hidden, paginate_slice, recent_request_row_height,
};

fn render_manage_link(ui: &mut Ui<'_>, p: &Palette, hover_bg: cpui::Color) -> (bool, Rect) {
    let (_, resp) = ui
        .row()
        .px(8.0)
        .py(2.0)
        .rounded_full()
        .hover(|s| s.bg(hover_bg))
        .items_center()
        .children_with_response(|ui| {
            ui.text("管理 →")
                .text_size(12.0)
                .font_weight(weight(500))
                .text_color(c(p.accent_text))
                .truncate();
        });
    pointer_on_hover(ui, &resp);
    (resp.clicked(), resp.rect())
}

impl TrayPopoverView {
    pub(super) fn render_usage_tab(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let hover_bg = state_layer_hover(p, false);
        let hide_accounts = self.prefs.hide_accounts;
        let latency_text = snap
            .summary
            .avg_latency_ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "—".into());

        let show_install_banner = !snap.usage_available && !snap.demo_mode;
        let quotas_per_page = if show_install_banner {
            QUOTAS_PER_PAGE_WITH_BANNER
        } else {
            QUOTAS_PER_PAGE
        };
        let ordered_quotas =
            self.prefs
                .order_and_filter_quota_items(snap.quotas.clone(), false, |q| {
                    (&q.plugin_id, &q.provider_id)
                });
        let all_hidden_by_prefs = !snap.quotas.is_empty() && ordered_quotas.is_empty();
        let (page_quotas, quota_page, quota_total_pages) =
            paginate_slice(&ordered_quotas, self.quotas_page, quotas_per_page);
        self.quotas_page = quota_page;

        let mut pager_action = PagerAction::None;
        let mut refresh_quotas = false;
        let mut open_plugins = false;
        let mut open_manage_quotas = false;

        ui.column()
            .w_fill()
            .gap(if show_install_banner { 6.0 } else { 8.0 })
            .children(|ui| {
                // 3-column KPI strip
                Self::tonal_panel(ui, p).children(|ui| {
                    ui.row().w_fill().items_stretch().children(|ui| {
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

                if show_install_banner {
                    let (_, banner_resp) = Self::tonal_panel(ui, p).children_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .px(12.0)
                            .py(7.0)
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                ui.text("安装用量统计插件后可持久化记录今日用量与明细")
                                    .w_fill()
                                    .text_size(11.5)
                                    .line_height(15.0)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                                let (_, install_resp) = ui
                                    .row()
                                    .px(8.0)
                                    .py(2.0)
                                    .rounded_full()
                                    .hover(|s| s.bg(hover_bg))
                                    .items_center()
                                    .children_with_response(|ui| {
                                        ui.text("去安装 →")
                                            .text_size(11.5)
                                            .font_weight(weight(500))
                                            .text_color(c(p.accent_text))
                                            .truncate();
                                    });
                                pointer_on_hover(ui, &install_resp);
                                if install_resp.clicked() {
                                    open_plugins = true;
                                }
                            });
                    });
                    #[cfg(test)]
                    {
                        self.test_probes.usage_install_banner_rect = Some(banner_resp.rect());
                    }
                    #[cfg(not(test))]
                    let _ = banner_resp;
                }

                // Provider quota header
                ui.row()
                    .w_fill()
                    .h(24.0)
                    .when(!show_install_banner, |r| r.mt(2.0))
                    .px(2.0)
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.text("模型供应商额度")
                            .text_size(12.5)
                            .font_weight(weight(600))
                            .line_height(16.0)
                            .text_color(c(p.text_primary))
                            .truncate();

                        ui.row().items_center().gap(6.0).children(|ui| {
                            pager_action = Self::render_pager(ui, p, quota_page, quota_total_pages);
                            let (manage_clicked, manage_rect) = render_manage_link(ui, p, hover_bg);
                            #[cfg(test)]
                            {
                                self.test_probes.usage_manage_link_rect = Some(manage_rect);
                            }
                            #[cfg(not(test))]
                            let _ = manage_rect;
                            if manage_clicked {
                                open_manage_quotas = true;
                            }
                            let (_, ref_resp) = ui
                                .row()
                                .h(24.0)
                                .px(8.0)
                                .rounded_full()
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .gap(4.0)
                                .children_with_response(|ui| {
                                    ui.icon(IconName::Refresh)
                                        .size(12.0)
                                        .text_color(c(p.accent_text));
                                    ui.text(if snap.quotas_loading {
                                        "刷新中…"
                                    } else {
                                        "刷新"
                                    })
                                    .text_size(12.0)
                                    .font_weight(weight(500))
                                    .line_height(16.0)
                                    .text_color(c(p.accent_text))
                                    .truncate();
                                });
                            pointer_on_hover(ui, &ref_resp);
                            if ref_resp.clicked() {
                                refresh_quotas = true;
                            }
                        });
                    });

                // Quota rows or empty state
                #[cfg(test)]
                let mut captured_quota_rows: Vec<(String, Rect)> = Vec::new();
                Self::tonal_panel(ui, p).children(|ui| {
                    if ordered_quotas.is_empty() {
                        ui.column()
                            .w_fill()
                            .px(14.0)
                            .py(16.0)
                            .items_center()
                            .gap(4.0)
                            .children(|ui| {
                                ui.text(if snap.quotas_loading {
                                    "正在查询供应商额度…"
                                } else if all_hidden_by_prefs {
                                    "已隐藏全部供应商额度"
                                } else {
                                    "暂无额度进度数据"
                                })
                                .text_size(13.0)
                                .font_weight(weight(500))
                                .line_height(18.0)
                                .text_color(c(p.text_primary));
                                ui.text(if all_hidden_by_prefs {
                                    if snap.usage_available {
                                        "点击右侧「管理 →」可在用量页恢复显示或调整顺序"
                                    } else {
                                        "点击右侧「管理 →」前往模型供应商查看额度与配置"
                                    }
                                } else {
                                    "点击右侧「刷新」按需获取各模型供应商剩余额度"
                                })
                                .text_size(12.0)
                                .line_height(16.0)
                                .text_color(c(p.text_secondary));
                            });
                    } else {
                        for (offset, quota) in page_quotas.iter().enumerate() {
                            if offset > 0 {
                                ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.65));
                            }
                            let row_rect = Self::render_quota_row(ui, p, quota, hide_accounts);
                            #[cfg(test)]
                            captured_quota_rows.push((quota.label.clone(), row_rect));
                            #[cfg(not(test))]
                            let _ = row_rect;
                        }
                    }
                });
                #[cfg(test)]
                {
                    self.test_probes.usage_quota_row_rects = captured_quota_rows;
                }
            });

        match pager_action {
            PagerAction::Prev if self.quotas_page > 0 => self.quotas_page -= 1,
            PagerAction::Next if self.quotas_page + 1 < quota_total_pages => self.quotas_page += 1,
            _ => {}
        }
        if refresh_quotas {
            self.emit(TrayEvent::RefreshQuotas);
        }
        if open_manage_quotas {
            let target_page = if snap.usage_available {
                PageId::Usage
            } else {
                PageId::Providers
            };
            self.emit(TrayEvent::OpenMainWindow(Some(target_page)));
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
            .children(|ui| {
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

    fn render_quota_row(
        ui: &mut Ui<'_>,
        p: &Palette,
        quota: &TrayQuotaItem,
        hide_accounts: bool,
    ) -> Rect {
        let masked_label = mask_if_hidden(&quota.label, hide_accounts);
        let pct = quota.used_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        let fill_hex = if !quota.healthy || pct >= 90.0 {
            p.error
        } else if pct >= 75.0 {
            p.warn
        } else {
            p.accent
        };
        let track_color = c(p.surface_container_high);
        let fill_color = c(fill_hex);

        let (_, row_resp) = ui
            .column()
            .w_fill()
            .min_h(if quota.used_pct.is_some() { 44.0 } else { 36.0 })
            .px(14.0)
            .py(7.0)
            .justify_center()
            .gap(5.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                ui.text(&masked_label)
                                    .text_size(13.0)
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .truncate();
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
        row_resp.rect()
    }

    pub(super) fn render_requests_tab(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &TraySnapshot,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let live_items: &[TrayInFlightItem] = &snap.in_flight[..snap.in_flight.len().min(3)];
        let remaining_slots = REQUESTS_VISIBLE_COUNT.saturating_sub(live_items.len());
        let visible_count = snap.recent_requests.len().min(remaining_slots);
        let visible_reqs = &snap.recent_requests[..visible_count];
        let total_visible = live_items.len() + visible_reqs.len();
        let fill_full_panel = live_items.is_empty() && visible_reqs.len() == REQUESTS_VISIBLE_COUNT;
        let row_h = recent_request_row_height(self.prefs.text_scale);
        let mut open_requests = false;
        let mut open_trace_id: Option<String> = None;
        let mut open_plugins = false;

        ui.column().w_fill().h_fill().gap(6.0).children(|ui| {
            // Section header (no pagination controls — fills panel cleanly)
            ui.row()
                .w_fill()
                .h(22.0)
                .px(2.0)
                .items_center()
                .justify_between()
                .children(|ui| {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        ui.text("最近请求")
                            .text_size(12.5)
                            .font_weight(weight(600))
                            .line_height(16.0)
                            .text_color(c(p.text_primary))
                            .truncate();
                        if !snap.in_flight.is_empty() {
                            ui.row()
                                .h(18.0)
                                .px(6.0)
                                .rounded_full()
                                .bg(c_alpha(
                                    p.primary_container,
                                    if p.is_dark() { 0.78 } else { 0.90 },
                                ))
                                .items_center()
                                .children(|ui| {
                                    ui.text(format_args!("进行中 {}", snap.in_flight.len()))
                                        .text_size(10.5)
                                        .font_weight(weight(600))
                                        .tabular_nums(true)
                                        .text_color(c(p.on_primary_container))
                                        .truncate();
                                });
                        }
                    });

                    let (_, all_resp) = ui
                        .row()
                        .h(22.0)
                        .px(8.0)
                        .rounded_full()
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .gap(3.0)
                        .children_with_response(|ui| {
                            ui.text("查看全部")
                                .text_size(12.0)
                                .font_weight(weight(500))
                                .line_height(16.0)
                                .text_color(c(p.accent_text))
                                .truncate();
                            ui.icon(IconName::ChevronRight)
                                .size(12.0)
                                .text_color(c(p.accent_text));
                        });
                    pointer_on_hover(ui, &all_resp);
                    if all_resp.clicked() {
                        open_requests = true;
                    }
                });

            // Full-height list panel filling available popover body with zero bottom gap
            #[cfg(test)]
            let mut captured_rows: Vec<(String, Rect)> = Vec::new();
            let (_, panel_resp) = Self::tonal_panel(ui, p)
                .h_fill()
                .children_with_response(|ui| {
                    if total_visible == 0 {
                        ui.column()
                            .w_fill()
                            .h_fill()
                            .px(14.0)
                            .items_center()
                            .justify_center()
                            .gap(6.0)
                            .children(|ui| {
                                if !snap.usage_available && !snap.demo_mode {
                                    ui.text("未安装用量与记录插件")
                                        .text_size(13.0)
                                        .font_weight(weight(500))
                                        .line_height(18.0)
                                        .text_color(c(p.text_primary));
                                    ui.text("安装后即可记录历史请求与完整上下文组成")
                                        .text_size(12.0)
                                        .line_height(16.0)
                                        .text_color(c(p.text_secondary));
                                    let (_, go_resp) = ui
                                        .row()
                                        .mt(2.0)
                                        .px(10.0)
                                        .py(4.0)
                                        .rounded_full()
                                        .bg(c_alpha(p.primary_container, 0.85))
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .children_with_response(|ui| {
                                            ui.text("前往插件市场 →")
                                                .text_size(12.0)
                                                .font_weight(weight(500))
                                                .text_color(c(p.on_primary_container));
                                        });
                                    pointer_on_hover(ui, &go_resp);
                                    if go_resp.clicked() {
                                        open_plugins = true;
                                    }
                                } else {
                                    ui.text("暂无请求记录")
                                        .text_size(13.0)
                                        .font_weight(weight(500))
                                        .line_height(18.0)
                                        .text_color(c(p.text_primary));
                                    ui.text("AI 工具经本地网关发起请求后会实时显示在这里")
                                        .text_size(12.0)
                                        .line_height(16.0)
                                        .text_color(c(p.text_secondary));
                                }
                            });
                    } else {
                        let mut rendered_any = false;
                        for live in live_items {
                            if rendered_any {
                                ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.55));
                            }
                            rendered_any = true;
                            if Self::render_inflight_row(ui, p, live, row_h) {
                                open_requests = true;
                            }
                        }
                        for req in visible_reqs {
                            if rendered_any {
                                ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.55));
                            }
                            rendered_any = true;
                            let (clicked, row_rect) =
                                Self::render_request_row(ui, p, req, row_h, fill_full_panel);
                            #[cfg(test)]
                            captured_rows.push((req.time_label.clone(), row_rect));
                            #[cfg(not(test))]
                            let _ = row_rect;
                            if clicked {
                                if !req.request_id.trim().is_empty() {
                                    open_trace_id = Some(req.request_id.clone());
                                } else {
                                    open_requests = true;
                                }
                            }
                        }
                    }
                });
            #[cfg(test)]
            {
                self.test_probes.requests_panel_rect = Some(panel_resp.rect());
                self.test_probes.request_row_rects = captured_rows;
            }
            #[cfg(not(test))]
            let _ = panel_resp;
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
        let (dot_hex, pill_bg, pill_fg) = match live.phase {
            RequestPhase::Thinking => (
                0x8B5CF6,
                c_alpha(0x8B5CF6, if p.is_dark() { 0.24 } else { 0.14 }),
                c(if p.is_dark() { 0xC4B5FD } else { 0x6D28D9 }),
            ),
            RequestPhase::ToolCalling | RequestPhase::Cancelled => (
                p.warn,
                c_alpha(p.warn, if p.is_dark() { 0.22 } else { 0.14 }),
                c(p.warn),
            ),
            RequestPhase::Answering => (
                p.ok,
                c_alpha(p.ok, if p.is_dark() { 0.22 } else { 0.14 }),
                c(p.ok),
            ),
            _ => (
                p.accent,
                c_alpha(p.accent, if p.is_dark() { 0.22 } else { 0.14 }),
                c(p.accent_text),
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
            .children_with_response(|ui| {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    Self::render_status_dot(ui, dot_hex);
                    ui.column().w_fill().gap(1.0).children(|ui| {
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
                ui.row()
                    .h(20.0)
                    .px(8.0)
                    .rounded_full()
                    .bg(pill_bg)
                    .items_center()
                    .children(|ui| {
                        ui.text(&live.phase_label)
                            .text_size(11.0)
                            .font_weight(weight(600))
                            .tabular_nums(true)
                            .text_color(pill_fg)
                            .truncate();
                    });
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
    ) -> (bool, Rect) {
        let hover_bg = state_layer_hover(p, false);
        let is_cancelled = req.status == 499 && !req.is_error;
        let dot_color = if is_cancelled {
            p.warn
        } else if req.is_error {
            p.error
        } else {
            p.ok
        };
        let tool_badge_bg = c_alpha(p.primary_container, if p.is_dark() { 0.72 } else { 0.86 });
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
            .children_with_response(|ui| {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    Self::render_status_dot(ui, dot_color);
                    ui.column().w_fill().gap(1.0).children(|ui| {
                        ui.row().w_fill().items_center().gap(5.0).children(|ui| {
                            ui.text(&req.target)
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .line_height(15.0)
                                .text_color(c(if is_cancelled {
                                    p.warn
                                } else if req.is_error {
                                    p.error
                                } else {
                                    p.text_primary
                                }))
                                .truncate();
                            if req.tool_call_count > 0 {
                                ui.row()
                                    .h(16.0)
                                    .px(5.0)
                                    .rounded_full()
                                    .bg(tool_badge_bg)
                                    .items_center()
                                    .children(|ui| {
                                        ui.text(format_args!("工具 ×{}", req.tool_call_count))
                                            .text_size(10.5)
                                            .font_weight(weight(500))
                                            .text_color(c(p.on_primary_container))
                                            .truncate();
                                    });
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

                ui.column().items_end().gap(1.0).children(|ui| {
                    let right_label = if is_cancelled {
                        "已取消"
                    } else {
                        req.latency_label.as_str()
                    };
                    ui.text(right_label)
                        .text_size(12.0)
                        .font_weight(weight(500))
                        .line_height(15.0)
                        .tabular_nums(true)
                        .text_color(c(if is_cancelled {
                            p.warn
                        } else if req.is_error {
                            p.error
                        } else {
                            p.text_primary
                        }))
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
        (resp.clicked(), resp.rect())
    }

    pub(super) fn render_tools_tab(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let hover_bg = state_layer_hover(p, false);
        let (page_servers, mcp_page, mcp_total_pages) =
            paginate_slice(&snap.mcp_servers, self.mcp_page, MCP_PER_PAGE);
        self.mcp_page = mcp_page;

        let mut pager_action = PagerAction::None;
        let mut open_page: Option<PageId> = None;

        Self::tonal_panel(ui, p).children(|ui| {
            let mut has_section = false;

            if snap.summary.mcp_enabled {
                has_section = true;
                let mcp_count = snap.mcp_servers.len();
                let mcp_header = format!("已启用 · {mcp_count} 项");
                #[cfg(test)]
                {
                    self.test_probes.mcp_header_text = Some(mcp_header.clone());
                    self.test_probes.mcp_rows = page_servers
                        .iter()
                        .map(|srv| (srv.label.clone(), srv.display_tag().to_string()))
                        .collect();
                }
                ui.column()
                    .w_fill()
                    .px(14.0)
                    .py(11.0)
                    .gap(7.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                ui.row().items_center().gap(7.0).children(|ui| {
                                    ui.icon(IconName::Globe)
                                        .size(14.0)
                                        .text_color(c(p.accent_text));
                                    ui.text("MCPs")
                                        .text_size(13.0)
                                        .font_weight(weight(600))
                                        .text_color(c(p.text_primary))
                                        .truncate();
                                    ui.text(&mcp_header)
                                        .text_size(12.0)
                                        .tabular_nums(true)
                                        .text_color(c(p.text_secondary))
                                        .truncate();
                                });

                                ui.row().items_center().gap(6.0).children(|ui| {
                                    pager_action =
                                        Self::render_pager(ui, p, mcp_page, mcp_total_pages);
                                    if render_manage_link(ui, p, hover_bg).0 {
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
                                    .children(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .min_w(0.0)
                                            .items_center()
                                            .gap(6.0)
                                            .children(|ui| {
                                                Self::render_status_dot(ui, p.ok);
                                                ui.text(&srv.label)
                                                    .w_fill()
                                                    .text_size(12.5)
                                                    .text_color(c(p.text_primary))
                                                    .truncate();
                                            });
                                        ui.row().max_w(160.0).children(|ui| {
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
                if has_section {
                    ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.65));
                }
                let skills_count = snap.skills_count;
                ui.row()
                    .w_fill()
                    .px(14.0)
                    .py(12.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().items_center().gap(7.0).children(|ui| {
                            ui.icon(IconName::FileMarkdown)
                                .size(14.0)
                                .text_color(c(p.accent_text));
                            ui.column().gap(1.0).children(|ui| {
                                ui.text("技能库")
                                    .text_size(13.0)
                                    .font_weight(weight(600))
                                    .text_color(c(p.text_primary))
                                    .truncate();
                                ui.text(format_args!("已启用 · {skills_count} 项本地技能"))
                                    .text_size(12.0)
                                    .tabular_nums(true)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                        });

                        if render_manage_link(ui, p, hover_bg).0 {
                            open_page = Some(PageId::Skills);
                        }
                    });
            }
        });

        match pager_action {
            PagerAction::Prev if self.mcp_page > 0 => self.mcp_page -= 1,
            PagerAction::Next if self.mcp_page + 1 < mcp_total_pages => self.mcp_page += 1,
            _ => {}
        }
        if let Some(page) = open_page {
            self.emit(TrayEvent::OpenMainWindow(Some(page)));
            self.dismiss(ui);
        }
    }
}
