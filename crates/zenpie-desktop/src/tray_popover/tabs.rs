//! `用量`, `请求记录`, and conditional `工具与技能` tabs inside [`TrayPopoverView`].

use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::shell::PageId;
use crate::tray::{TrayEvent, TrayQuotaItem, TrayRequestItem, TraySnapshot, format_compact_tokens};
use crate::ui::motion::state_layer_hover;

use super::{
    MCP_PER_PAGE, QUOTAS_PER_PAGE, REQUESTS_PER_PAGE, TABULAR_NUMS, TrayPopoverView, c,
    mask_if_hidden, paginate_slice, scaled_rem, weight,
};

impl TrayPopoverView {
    pub(super) fn render_usage_tab(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let hide_accounts = self.prefs.hide_accounts;
        let latency_text = snap
            .summary
            .avg_latency_ms
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "—".into());

        let kpi_cell = |label: &'static str, val: String, with_left_border: bool| {
            div()
                .flex_1()
                .min_w_0()
                .h(px(56.))
                .px(px(14.))
                .py(px(8.))
                .when(with_left_border, |d| {
                    d.border_l_1().border_color(c(p.hairline).opacity(0.65))
                })
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(scaled_rem(11.5))
                        .line_height(scaled_rem(15.))
                        .text_color(c(p.text_secondary))
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    div()
                        .text_size(scaled_rem(16.))
                        .font_weight(weight(600))
                        .line_height(scaled_rem(20.))
                        .font_features(TABULAR_NUMS.clone())
                        .text_color(c(p.text_primary))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(val),
                )
        };

        let kpi_strip = self.tonal_panel().child(
            div()
                .w_full()
                .flex()
                .items_stretch()
                .child(kpi_cell(
                    "今日请求",
                    snap.summary.today_requests.to_string(),
                    false,
                ))
                .child(kpi_cell(
                    "今日 Token",
                    format_compact_tokens(snap.summary.today_tokens),
                    true,
                ))
                .child(kpi_cell("平均耗时", latency_text, true)),
        );

        let (page_quotas, quota_page, quota_total_pages) =
            paginate_slice(&snap.quotas, self.quotas_page, QUOTAS_PER_PAGE);
        let quota_pager = self.render_pager(
            "tray-quotas-pager",
            quota_page,
            quota_total_pages,
            move |this, _, _, cx| {
                if this.quotas_page > 0 {
                    this.quotas_page -= 1;
                    cx.notify();
                }
            },
            move |this, _, _, cx| {
                if this.quotas_page + 1 < quota_total_pages {
                    this.quotas_page += 1;
                    cx.notify();
                }
            },
            cx,
        );

        let mut quota_box = self.tonal_panel();
        if snap.quotas.is_empty() {
            quota_box = quota_box.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(scaled_rem(13.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(18.))
                            .text_color(c(p.text_primary))
                            .child(if snap.quotas_loading {
                                "正在查询供应商额度…"
                            } else {
                                "暂无额度进度数据"
                            }),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_secondary))
                            .child("点击右侧「刷新」按需获取各模型供应商剩余额度"),
                    ),
            );
        } else {
            for (offset, q) in page_quotas.iter().enumerate() {
                quota_box = quota_box.child(self.render_quota_row(offset, q, hide_accounts));
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(kpi_strip)
            .child(
                div()
                    .w_full()
                    .h(px(24.))
                    .mt(px(2.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_primary))
                            .child("模型供应商额度"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when_some(quota_pager, |d, pg| d.child(pg))
                            .child(
                                div()
                                    .id("tray-usage-refresh-quota")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .rounded_full()
                                    .hover(move |d| d.bg(hover_bg))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        Icon::new(IconName::RefreshCw)
                                            .size(px(12.))
                                            .text_color(c(p.accent_text)),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.))
                                            .font_weight(weight(500))
                                            .line_height(scaled_rem(16.))
                                            .text_color(c(p.accent_text))
                                            .child(if snap.quotas_loading {
                                                "刷新中…"
                                            } else {
                                                "刷新"
                                            }),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                        this.emit(TrayEvent::RefreshQuotas);
                                    })),
                            ),
                    ),
            )
            .child(quota_box)
    }

    fn render_quota_row(
        &self,
        idx: usize,
        quota: &TrayQuotaItem,
        hide_accounts: bool,
    ) -> impl IntoElement {
        let p = self.palette;
        let label = mask_if_hidden(&quota.label, hide_accounts);
        let pct = quota.used_pct.unwrap_or(0.0).clamp(0.0, 100.0);
        let fill_color = if !quota.healthy || pct >= 90.0 {
            p.error
        } else if pct >= 75.0 {
            p.warn
        } else {
            p.accent
        };

        div()
            .w_full()
            .min_h(px(if quota.used_pct.is_some() { 44. } else { 36. }))
            .flex_shrink_0()
            .px(px(14.))
            .py(px(7.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.65))
            })
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(scaled_rem(13.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.text_primary))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .when_some(quota.reset_hint.clone(), |d, hint| {
                                d.child(
                                    div()
                                        .text_size(scaled_rem(11.5))
                                        .text_color(c(p.text_tertiary))
                                        .whitespace_nowrap()
                                        .child(hint),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_secondary))
                            .whitespace_nowrap()
                            .child(quota.remaining_text.clone()),
                    ),
            )
            .when(quota.used_pct.is_some(), |d| {
                d.child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(c(p.surface_container_high))
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct / 100.0))
                                .rounded_full()
                                .bg(c(fill_color)),
                        ),
                )
            })
    }

    pub(super) fn render_requests_tab(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let (page_reqs, req_page, req_total_pages) =
            paginate_slice(&snap.recent_requests, self.requests_page, REQUESTS_PER_PAGE);
        let pager = self.render_pager(
            "tray-requests-pager",
            req_page,
            req_total_pages,
            move |this, _, _, cx| {
                if this.requests_page > 0 {
                    this.requests_page -= 1;
                    cx.notify();
                }
            },
            move |this, _, _, cx| {
                if this.requests_page + 1 < req_total_pages {
                    this.requests_page += 1;
                    cx.notify();
                }
            },
            cx,
        );

        let header = div()
            .w_full()
            .h(px(24.))
            .px(px(2.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(scaled_rem(12.5))
                    .font_weight(weight(600))
                    .line_height(scaled_rem(16.))
                    .text_color(c(p.text_primary))
                    .child(if snap.recent_requests.is_empty() {
                        "最近请求".to_string()
                    } else {
                        format!("最近请求（{}）", snap.recent_requests.len())
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(pager, |d, pg| d.child(pg))
                    .child(
                        div()
                            .id("tray-requests-view-all")
                            .h(px(24.))
                            .px(px(8.))
                            .rounded_full()
                            .hover(move |d| d.bg(hover_bg))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(scaled_rem(12.))
                                    .font_weight(weight(500))
                                    .text_color(c(p.accent_text))
                                    .whitespace_nowrap()
                                    .child("查看全部"),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px(12.))
                                    .text_color(c(p.accent_text)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Requests)));
                                this.dismiss(window);
                            })),
                    ),
            );

        let mut list_box = self.tonal_panel();
        if snap.recent_requests.is_empty() {
            list_box = list_box.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(28.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(scaled_rem(13.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(18.))
                            .text_color(c(p.text_primary))
                            .child("暂无请求记录"),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .line_height(scaled_rem(16.))
                            .text_color(c(p.text_secondary))
                            .child("AI 工具经本地网关发起请求后会实时显示在这里"),
                    ),
            );
        } else {
            for (offset, req) in page_reqs.iter().enumerate() {
                list_box = list_box.child(self.render_request_row(offset, req, cx));
            }
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(header)
            .child(list_box)
    }

    fn render_request_row(
        &self,
        offset: usize,
        req: &TrayRequestItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let dot_color = if req.is_error { p.error } else { p.ok };
        let tool_badge_bg = c(p.primary_container).opacity(if p.is_dark() { 0.72 } else { 0.86 });
        let sub_text = match &req.tokens_label {
            Some(tok) => format!("{} · {tok}", req.agent_label),
            None => req.agent_label.clone(),
        };

        div()
            .id(SharedString::from(format!("tray-req-row-{offset}")))
            .w_full()
            .h(px(44.))
            .px(px(12.))
            .when(offset > 0, |d| {
                d.border_t_1().border_color(c(p.hairline).opacity(0.55))
            })
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(self.status_dot(dot_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(scaled_rem(12.5))
                                            .font_weight(weight(500))
                                            .line_height(scaled_rem(16.))
                                            .text_color(c(if req.is_error {
                                                p.error
                                            } else {
                                                p.text_primary
                                            }))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(req.target.clone()),
                                    )
                                    .when(req.tool_call_count > 0, |d| {
                                        d.child(
                                            div()
                                                .flex_none()
                                                .h(px(16.))
                                                .px(px(5.))
                                                .rounded_full()
                                                .bg(tool_badge_bg)
                                                .flex()
                                                .items_center()
                                                .text_size(scaled_rem(10.5))
                                                .font_weight(weight(500))
                                                .text_color(c(p.on_primary_container))
                                                .whitespace_nowrap()
                                                .child(format!("工具 ×{}", req.tool_call_count)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(scaled_rem(11.5))
                                    .line_height(scaled_rem(15.))
                                    .text_color(c(p.text_secondary))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(sub_text),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .line_height(scaled_rem(16.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if req.is_error {
                                p.error
                            } else {
                                p.text_primary
                            }))
                            .whitespace_nowrap()
                            .child(req.latency_label.clone()),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(11.))
                            .line_height(scaled_rem(14.))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(p.text_tertiary))
                            .whitespace_nowrap()
                            .child(req.time_label.clone()),
                    ),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Requests)));
                this.dismiss(window);
            }))
    }

    pub(super) fn render_tools_tab(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let mut panel = self.tonal_panel();
        let mut has_section = false;

        if snap.summary.mcp_enabled {
            has_section = true;
            let mcp_count = snap.mcp_servers.len();
            let (page_servers, mcp_page, mcp_total_pages) =
                paginate_slice(&snap.mcp_servers, self.mcp_page, MCP_PER_PAGE);
            let mcp_pager = self.render_pager(
                "tray-mcp-pager",
                mcp_page,
                mcp_total_pages,
                move |this, _, _, cx| {
                    if this.mcp_page > 0 {
                        this.mcp_page -= 1;
                        cx.notify();
                    }
                },
                move |this, _, _, cx| {
                    if this.mcp_page + 1 < mcp_total_pages {
                        this.mcp_page += 1;
                        cx.notify();
                    }
                },
                cx,
            );
            let mut mcp_block = div()
                .w_full()
                .px(px(14.))
                .py(px(11.))
                .flex()
                .flex_col()
                .gap(px(7.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .child(
                                    Icon::new(IconName::Network)
                                        .size(px(14.))
                                        .text_color(c(p.accent_text)),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(600))
                                        .text_color(c(p.text_primary))
                                        .child("MCP 工具"),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_features(TABULAR_NUMS.clone())
                                        .text_color(c(p.text_secondary))
                                        .child(format!("已启用 · {mcp_count} 个服务")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when_some(mcp_pager, |d, pg| d.child(pg))
                                .child(
                                    div()
                                        .id("tray-tools-open-mcp")
                                        .px(px(8.))
                                        .py(px(2.))
                                        .rounded_full()
                                        .hover(move |d| d.bg(hover_bg))
                                        .cursor_pointer()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(500))
                                        .text_color(c(p.accent_text))
                                        .child("管理 →")
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, _| {
                                                this.emit(TrayEvent::OpenMainWindow(Some(
                                                    PageId::Mcp,
                                                )));
                                                this.dismiss(window);
                                            },
                                        )),
                                ),
                        ),
                );

            if snap.mcp_servers.is_empty() {
                mcp_block = mcp_block.child(
                    div()
                        .text_size(scaled_rem(12.))
                        .text_color(c(p.text_tertiary))
                        .child("内置联网搜索可用，尚未添加外部 MCP 服务"),
                );
            } else {
                for srv in page_servers {
                    mcp_block = mcp_block.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.status_dot(p.ok))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.5))
                                            .text_color(c(p.text_primary))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(srv.label.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .max_w(px(160.))
                                    .text_size(scaled_rem(11.5))
                                    .text_color(c(p.text_tertiary))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(srv.id.clone()),
                            ),
                    );
                }
            }
            panel = panel.child(mcp_block);
        }

        if snap.summary.skills_enabled {
            let skills_count = snap.skills_count;
            panel = panel.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .when(has_section, |d| {
                        d.border_t_1().border_color(c(p.hairline).opacity(0.65))
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px(14.))
                                    .text_color(c(p.accent_text)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_size(scaled_rem(13.))
                                            .font_weight(weight(600))
                                            .text_color(c(p.text_primary))
                                            .child("技能库"),
                                    )
                                    .child(
                                        div()
                                            .text_size(scaled_rem(12.))
                                            .font_features(TABULAR_NUMS.clone())
                                            .text_color(c(p.text_secondary))
                                            .child(format!("已启用 · {skills_count} 项本地技能")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("tray-tools-open-skills")
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .hover(move |d| d.bg(hover_bg))
                            .cursor_pointer()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.accent_text))
                            .child("管理 →")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                                this.emit(TrayEvent::OpenMainWindow(Some(PageId::Skills)));
                                this.dismiss(window);
                            })),
                    ),
            );
        }

        panel
    }
}
