//! `用量`, `本地服务`, and conditional `工具与技能` tabs inside [`TrayPopoverView`].

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::shell::PageId;
use crate::tray::{
    TrayEvent, TrayQuotaItem, TraySnapshot, TrayUpdatePhase, format_compact_tokens,
    format_endpoint_url, format_uptime_cn, tray_update_action_hint, tray_update_phase_label,
};
use crate::ui::motion::state_layer_hover;

use super::{
    MCP_PER_PAGE, QUOTAS_PER_PAGE, TABULAR_NUMS, TrayPopoverView, c, mask_if_hidden,
    paginate_slice, scaled_rem, weight,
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

    pub(super) fn render_gateway_tab(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let url_for_copy = url.clone();
        let mono_family = cx.theme().mono_font_family.clone();
        let copied = self.copied_endpoint;

        let status_label = if snap.gateway_busy {
            if snap.summary.gateway_running {
                "正在暂停服务…"
            } else {
                "正在启动服务…"
            }
        } else if snap.summary.gateway_running {
            "服务运行中"
        } else {
            "服务已暂停"
        };

        let meta_caption = if snap.summary.gateway_running {
            format!(
                "已运行 {} · v{}",
                format_uptime_cn(snap.uptime_secs),
                snap.version
            )
        } else {
            format!("v{}", snap.version)
        };

        let toggle_label = if snap.gateway_busy {
            "处理中…"
        } else if snap.summary.gateway_running {
            "暂停服务"
        } else {
            "启动服务"
        };

        let update_label = tray_update_phase_label(&snap.summary, &snap.update_phase);
        let update_hint = tray_update_action_hint(&snap.summary, &snap.update_phase);
        let update_busy = snap.update_phase.is_busy();
        let has_update = snap.summary.update_version.is_some()
            || matches!(
                snap.update_phase,
                TrayUpdatePhase::Downloading { .. }
                    | TrayUpdatePhase::Applying { .. }
                    | TrayUpdatePhase::Ready { .. }
            );

        let panel =
            self.tonal_panel()
                // Row 1: Live status + uptime
                .child(
                    div()
                        .w_full()
                        .min_h(px(60.))
                        .px(px(14.))
                        .py(px(12.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(self.status_dot(self.status_color(snap)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(scaled_rem(13.5))
                                                .font_weight(weight(600))
                                                .line_height(scaled_rem(18.))
                                                .text_color(c(p.text_primary))
                                                .child(status_label),
                                        )
                                        .child(
                                            div()
                                                .text_size(scaled_rem(12.))
                                                .line_height(scaled_rem(16.))
                                                .font_features(TABULAR_NUMS.clone())
                                                .text_color(c(p.text_secondary))
                                                .child(meta_caption),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("tray-gateway-toggle-btn")
                                .flex_none()
                                .h(px(30.))
                                .px(px(12.))
                                .rounded_full()
                                .bg(c(if snap.summary.gateway_running {
                                    p.surface_container_high
                                } else {
                                    p.primary_container
                                }))
                                .hover(move |d| d.bg(hover_bg))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.5))
                                        .font_weight(weight(500))
                                        .text_color(c(if snap.summary.gateway_running {
                                            p.text_primary
                                        } else {
                                            p.on_primary_container
                                        }))
                                        .whitespace_nowrap()
                                        .child(toggle_label),
                                )
                                .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                                    this.emit(TrayEvent::ToggleGateway);
                                })),
                        ),
                )
                // Row 2: One-click copy local address
                .child(
                    div()
                        .w_full()
                        .min_h(px(60.))
                        .px(px(14.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(c(p.hairline).opacity(0.65))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .line_height(scaled_rem(16.))
                                        .text_color(c(p.text_secondary))
                                        .child("本地接入地址"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_family)
                                        .font_features(TABULAR_NUMS.clone())
                                        .text_size(scaled_rem(12.5))
                                        .line_height(scaled_rem(17.))
                                        .text_color(c(p.text_primary))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(url),
                                ),
                        )
                        .child(
                            div()
                                .id("tray-gateway-copy-btn")
                                .flex_none()
                                .h(px(28.))
                                .px(px(10.))
                                .rounded_full()
                                .bg(c(p.surface_container_high))
                                .hover(move |d| d.bg(hover_bg))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .size(px(12.))
                                    .text_color(c(if copied { p.ok } else { p.text_secondary })),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(500))
                                        .text_color(c(if copied { p.ok } else { p.text_primary }))
                                        .whitespace_nowrap()
                                        .child(if copied { "已复制" } else { "复制地址" }),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.copy_endpoint(url_for_copy.clone(), cx);
                                })),
                        ),
                )
                // Row 3: Update check / version hint
                .child(
                    div()
                        .id("tray-gateway-update-row")
                        .w_full()
                        .min_h(px(46.))
                        .px(px(14.))
                        .py(px(11.))
                        .border_t_1()
                        .border_color(c(p.hairline).opacity(0.65))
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
                                .child(Icon::new(IconName::RefreshCw).size(px(13.)).text_color(c(
                                    if has_update {
                                        p.accent_text
                                    } else {
                                        p.text_secondary
                                    },
                                )))
                                .child(
                                    div()
                                        .text_size(scaled_rem(13.))
                                        .font_weight(weight(if has_update { 600 } else { 500 }))
                                        .line_height(scaled_rem(18.))
                                        .text_color(c(if has_update {
                                            p.accent_text
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(update_label),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(scaled_rem(12.))
                                .text_color(c(if has_update {
                                    p.accent_text
                                } else {
                                    p.text_tertiary
                                }))
                                .whitespace_nowrap()
                                .child(update_hint),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            if !update_busy {
                                this.emit(TrayEvent::UpdateNow);
                            }
                        })),
                );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(panel)
            .when_some(snap.status_notice.clone(), |d, notice| {
                d.child(
                    div()
                        .w_full()
                        .px(px(12.))
                        .py(px(7.))
                        .rounded(px(10.))
                        .bg(c(p.surface_container_high).opacity(0.75))
                        .text_size(scaled_rem(12.))
                        .text_color(c(p.text_secondary))
                        .child(notice),
                )
            })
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
