//! 请求记录右侧 468px 详情抽屉（`TraceDetailDrawer`，无状态 `RenderOnce` 子视图）。
//!
//! 自上而下：结论句与耗时读数 → 链路（每跳的状态码和失败原因只在这里出现一次）→ 下一步。
//! 不设页脚（The Silent Footer Rule）。

use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Entity, IntoElement, ParentElement as _, RenderOnce, Styled,
    Window, div, px,
};

use super::traces_panel::{hop_display_name, hop_failed, trace_outcome_headline};
use crate::demo::normalize_agent_id;
use crate::federation::TraceRow;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, SettingRow, StatusTone, ZpButton, compact_latency_ms, compact_tps_label,
};
use crate::ui::state::{DesktopModel, DesktopStore};

/// 单条请求记录的详情抽屉。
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

/// 分区标签：Label 字号、`ink-3`，上方一条 `line`（DESIGN.md 设置面板的分区写法）。
fn section_label(text: &'static str, cx: &App) -> AnyElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .w_full()
        .h(px_to_rems(32.0))
        .px(tokens.spacing.xl)
        .flex()
        .items_center()
        .border_t_1()
        .border_color(c.line)
        .text_color(c.ink_3)
        .zp_text(tokens.typography.label, &fonts)
        .child(text)
        .into_any_element()
}

impl RenderOnce for TraceDetailDrawer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row = &self.row;
        let headline_color = match DesktopModel::trace_final_status_tone(row) {
            StatusTone::Err => c.err_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Live | StatusTone::Neutral => c.ink,
        };

        let mut metrics: Vec<(&'static str, String)> =
            vec![("总耗时", compact_latency_ms(row.total_ms as u32))];
        if let Some(ttft) = row.ttft_ms {
            metrics.push(("首字", compact_latency_ms(ttft as u32)));
        }
        if let Some(tps) = DesktopModel::trace_tokens_per_sec(row) {
            metrics.push(("生成速率", format!("{} tok/s", compact_tps_label(tps))));
        }
        let summary =
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.xl)
                .gap(tokens.spacing.lg)
                .child(
                    div()
                        .text_color(headline_color)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child(trace_outcome_headline(row)),
                )
                .child(h_flex().w_full().gap(tokens.spacing.xxl).children(
                    metrics.into_iter().map(|(key, value)| {
                        v_flex()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(key),
                            )
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(value),
                            )
                    }),
                ));

        let max_ms = row
            .hops
            .iter()
            .map(|h| h.latency_ms)
            .max()
            .unwrap_or(1)
            .max(1);
        // 只有一跳时它的耗时就是总耗时，耗时条也没有比较对象，两者都不画。
        let compare_hops = row.hops.len() > 1;
        let mut hop_rows: Vec<AnyElement> = Vec::with_capacity(row.hops.len());
        for hop in &row.hops {
            let failed = hop_failed(hop);
            let hop_color = if !failed {
                c.ink
            } else if hop.status == Some(429) {
                c.warn_fg
            } else {
                c.err_fg
            };
            let bar_color = if failed { hop_color } else { c.ink_3 };
            let bar_ratio = ((hop.latency_ms as f32) / (max_ms as f32)).clamp(0.08, 1.0);
            hop_rows.push(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(hop_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(hop_display_name(hop)),
                            )
                            .when_some(hop.status, |this, code| {
                                this.child(
                                    div()
                                        .text_color(if failed { hop_color } else { c.ink_3 })
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("HTTP {code}")),
                                )
                            })
                            .when(compare_hops, |this| {
                                this.child(
                                    div()
                                        .w(px_to_rems(64.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(compact_latency_ms(hop.latency_ms as u32)),
                                )
                            }),
                    )
                    .when(compare_hops, |this| {
                        this.child(
                            div()
                                .w_full()
                                .h(px(3.0))
                                .bg(c.line)
                                .rounded(tokens.radius.xs)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(bar_ratio))
                                        .bg(bar_color)
                                        .rounded(tokens.radius.xs),
                                ),
                        )
                    })
                    .when_some(
                        hop.detail.as_deref().filter(|s| !s.trim().is_empty()),
                        |this, detail| {
                            this.child(
                                div()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(detail.to_string()),
                            )
                        },
                    )
                    .into_any_element(),
            );
        }
        // 没有逐跳记录时，网关给出的错误摘要是唯一的原因说明。
        if row.hops.is_empty()
            && let Some(err) = row
                .error_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        {
            hop_rows.push(
                div()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(err.to_string())
                    .into_any_element(),
            );
        }

        let agent_display = {
            let norm = normalize_agent_id(&row.agent);
            self.store
                .read(cx)
                .model()
                .agents()
                .iter()
                .find(|a| normalize_agent_id(&a.agent_id) == norm)
                .map_or_else(|| row.agent.clone(), |a| a.name.clone())
        };
        let first_provider = row.hops.iter().find_map(|h| h.provider.clone());
        let failed_peer = row
            .hops
            .iter()
            .find(|h| h.target == "peer" && hop_failed(h))
            .and_then(|h| h.peer_id.clone());
        let summary_text = DesktopModel::format_trace_summary(row);
        let req_id = row.request_id.clone();
        let agent_for_jump = row.agent.clone();

        let store_agent = self.store.clone();
        let mut next_rows: Vec<AnyElement> = vec![
            SettingRow::new("rt-trace-next-agent", "调用方")
                .status(agent_display, StatusTone::Neutral)
                .control(
                    ZpButton::new("rt-trace-jump-agent")
                        .small()
                        .label("查看")
                        .on_click(move |_, _, cx| {
                            store_agent.update(cx, |s, cx| {
                                s.open_agent_in_workbench(&agent_for_jump, cx);
                            });
                        }),
                )
                .into_any_element(),
        ];
        if let Some(pool_id) = first_provider {
            let store_pool = self.store.clone();
            next_rows.push(
                SettingRow::new("rt-trace-next-pool", "供应商")
                    .status(pool_id.clone(), StatusTone::Neutral)
                    .control(
                        ZpButton::new("rt-trace-jump-pool")
                            .small()
                            .label("查看")
                            .on_click(move |_, _, cx| {
                                store_pool.update(cx, |s, cx| {
                                    s.open_pool_in_models(&pool_id, cx);
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }
        if let Some(peer_id) = failed_peer {
            let store_probe = self.store.clone();
            next_rows.push(
                SettingRow::new("rt-trace-next-peer", "远程节点")
                    .status(peer_id.clone(), StatusTone::Neutral)
                    .control(
                        ZpButton::new("rt-trace-probe-peer")
                            .small()
                            .label("测试连通")
                            .on_click(move |_, _, cx| {
                                let id = peer_id.clone();
                                store_probe.update(cx, |s, cx| s.probe_peer_flow(id, cx));
                            }),
                    )
                    .into_any_element(),
            );
        }
        let store_copy = self.store.clone();
        next_rows.push(
            SettingRow::new("rt-trace-next-copy", "请求摘要")
                .control(
                    ZpButton::new("rt-trace-copy-summary")
                        .small()
                        .icon(IconName::Copy)
                        .label("复制")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(summary_text.clone()));
                            store_copy.update(cx, |s, cx| s.notify_trace_copied(&req_id, cx));
                        }),
                )
                .into_any_element(),
        );

        let store_close = self.store;
        DetailDrawer::new("rt-trace-detail-drawer", row.target.clone())
            .subtitle(row.request_id.clone())
            .content_key(format!("trace:{}", row.request_id))
            .presence_progress(self.presence_progress)
            .closing(self.closing)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| {
                    if let Some(id) = s.model().expanded_trace_id().map(ToString::to_string) {
                        s.toggle_expanded_trace(&id, cx);
                    }
                });
            })
            .child(summary)
            .when(!hop_rows.is_empty(), |this| {
                this.child(section_label("链路", cx))
                    .child(v_flex().w_full().pb(tokens.spacing.sm).children(hop_rows))
            })
            .child(section_label("下一步", cx))
            .child(v_flex().w_full().children(next_rows))
    }
}
