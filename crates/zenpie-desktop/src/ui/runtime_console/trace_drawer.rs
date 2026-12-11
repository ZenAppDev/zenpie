//! 请求记录右侧 468px 详情抽屉（`TraceDetailDrawer`，无状态 `RenderOnce` 子视图）。

use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Entity, IntoElement, ParentElement as _, RenderOnce, Styled, Window, div,
    px,
};

use crate::federation::TraceRow;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{DetailDrawer, ZpButton, compact_latency_ms, compact_tps_label};
use crate::ui::state::{DesktopModel, DesktopStore};

/// 单条请求记录的逐跳瀑布流与跳转操作抽屉。
#[derive(IntoElement)]
pub(super) struct TraceDetailDrawer {
    row: TraceRow,
    closing: bool,
    presence_progress: f32,
    store: Entity<DesktopStore>,
}

impl TraceDetailDrawer {
    pub(super) fn new(
        row: TraceRow,
        closing: bool,
        presence_progress: f32,
        store: Entity<DesktopStore>,
    ) -> Self {
        Self {
            row,
            closing,
            presence_progress,
            store,
        }
    }
}

impl RenderOnce for TraceDetailDrawer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row = &self.row;
        let req_id = row.request_id.clone();
        let summary_text = DesktopModel::format_trace_summary(row);
        let store_copy = self.store.clone();
        let store_close = self.store.clone();
        let store_agent = self.store.clone();
        let agent_for_jump = row.agent.clone();
        let first_provider = row.hops.iter().find_map(|h| h.provider.clone());
        let store_pool = self.store;

        let is_err = DesktopModel::trace_is_error(row);
        let is_fallback = DesktopModel::trace_triggered_fallback(row);
        let status_color = if is_err {
            c.err_fg
        } else if is_fallback {
            c.warn_fg
        } else {
            c.live_fg
        };
        let speed_text = DesktopModel::trace_tokens_per_sec(row).map_or_else(
            || "—".to_string(),
            |tps| format!("{} tok/s", compact_tps_label(tps)),
        );
        let ttft_text = row
            .ttft_ms
            .map_or_else(|| "—".to_string(), |ms| compact_latency_ms(ms as u32));

        let mut hops_list = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(format!("路由跳链（{} 跳）", row.hops.len())),
            );

        if row.hops.is_empty() {
            hops_list = hops_list.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("无多跳上游记录"),
            );
        } else {
            let max_ms = row
                .hops
                .iter()
                .map(|h| h.latency_ms)
                .max()
                .unwrap_or(1)
                .max(1);
            for (ix, hop) in row.hops.iter().enumerate() {
                let target_label = if hop.target == "peer" {
                    format!("远程节点 · {}", hop.peer_id.as_deref().unwrap_or("unknown"))
                } else {
                    hop.provider
                        .as_deref()
                        .or(hop.plugin.as_deref())
                        .unwrap_or(hop.target.as_str())
                        .to_string()
                };
                let hop_color = if hop.status == Some(429) {
                    c.warn_fg
                } else if hop.status.is_some_and(|s| s >= 400) {
                    c.err_fg
                } else {
                    c.ink
                };
                let bar_ratio = ((hop.latency_ms as f32) / (max_ms as f32)).clamp(0.08, 1.0);
                hops_list = hops_list.child(
                    v_flex()
                        .w_full()
                        .py(tokens.spacing.sm)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .items_baseline()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("#{}", ix + 1)),
                                        )
                                        .child(
                                            div()
                                                .text_color(hop_color)
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(target_label),
                                        )
                                        .when_some(hop.status, |this, code| {
                                            this.child(
                                                div()
                                                    .text_color(hop_color)
                                                    .zp_text(tokens.typography.mono, &fonts)
                                                    .zp_tabular_nums()
                                                    .child(format!("HTTP {code}")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(compact_latency_ms(hop.latency_ms as u32)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(3.0))
                                .bg(c.line)
                                .rounded(tokens.radius.xs)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(bar_ratio))
                                        .bg(hop_color)
                                        .rounded(tokens.radius.xs),
                                ),
                        )
                        .when_some(
                            hop.detail.as_deref().filter(|s| !s.trim().is_empty()),
                            |this, detail| {
                                this.child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(detail.to_string()),
                                )
                            },
                        ),
                );
            }
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        ZpButton::new("rt-trace-jump-agent")
                            .ghost()
                            .small()
                            .label("查看 Agent")
                            .on_click(move |_, _, cx| {
                                store_agent.update(cx, |s, cx| {
                                    s.open_agent_in_workbench(&agent_for_jump, cx);
                                });
                            }),
                    )
                    .when_some(first_provider, |this, pool_id| {
                        this.child(
                            ZpButton::new("rt-trace-jump-pool")
                                .ghost()
                                .small()
                                .label("查看供应商")
                                .on_click(move |_, _, cx| {
                                    store_pool.update(cx, |s, cx| {
                                        s.open_pool_in_models(&pool_id, cx);
                                    });
                                }),
                        )
                    }),
            )
            .child(
                ZpButton::new("rt-trace-copy-summary")
                    .small()
                    .icon(IconName::Copy)
                    .label("复制摘要")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(summary_text.clone()));
                        store_copy.update(cx, |s, cx| s.notify_trace_copied(&req_id, cx));
                    }),
            );

        DetailDrawer::new("rt-trace-detail-drawer", row.target.clone())
            .subtitle(format!("{} · {}", row.request_id, row.agent))
            .content_key(format!("trace:{}", row.request_id))
            .presence_progress(self.presence_progress)
            .closing(self.closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| {
                    if let Some(id) = s.model().expanded_trace_id().map(ToString::to_string) {
                        s.toggle_expanded_trace(&id, cx);
                    }
                });
            })
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.lg)
                    .border_b_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("状态"),
                            )
                            .child(
                                div()
                                    .text_color(status_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("HTTP {}", row.status)),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("耗时 / 首字 / 速率"),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!(
                                        "{} · {} · {}",
                                        compact_latency_ms(row.total_ms as u32),
                                        ttft_text,
                                        speed_text
                                    )),
                            ),
                    )
                    .when_some(
                        row.error_summary
                            .as_deref()
                            .filter(|s| !s.trim().is_empty()),
                        |this, err| {
                            this.child(
                                div()
                                    .pt(tokens.spacing.xs)
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(err.to_string()),
                            )
                        },
                    ),
            )
            .child(hops_list)
    }
}
