//! 运行控制台顶部 4 格精密仪器 telemetry deck（Token 吞吐 / Cache 命中率 / 首字延迟脉冲 / 路由健康）。
//!
//! 视觉上呼应工作台天体仪左侧 HUD（`slab` 底 + `1px line` 发丝线分栏 + `24` 格游标 + 整数像素方角柱图），
//! 严格遵守 `DESIGN.md`：
//! - **The One Pixel Readout Rule**：主数字使用 `18px Geist Mono` `tabular-nums`，绝不使用 `24px Pixel Square`（由 `PageHead` 独占）；
//! - **The Status-Only Color Rule**：Token 构成条全单色灰阶；仅 Cache `Vernier` 尖端与容灾/错误阈值使用语义色；
//! - **0px Square Pixel Rule**：方柱与游标均贴合设备整数像素、零圆角。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Bounds, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Styled, canvas, div, fill, point, px, relative, size,
};

use crate::federation::TraceRow;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::{FontRole, TypeRole, px_to_rems};
use crate::ui::components::{StatusTone, VernierScaleView, VernierTone, compact_latency_ms};
use crate::ui::state::DesktopModel;

const DECK_HEIGHT_PX: f32 = 84.0;
const MAX_IMPULSES: usize = 24;
const DECK_VALUE_ROLE: TypeRole =
    TypeRole::new(FontRole::Mono, 18.0, FontWeight::SEMIBOLD, 1.15, -0.02);

/// 单次请求在首字延迟微脉冲图中的柱高与状态色调。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TraceImpulse {
    /// 相对当前窗口峰值归一化的高度（`0.18..=1.0`）。
    pub height_ratio: f32,
    /// 对应语义状态（普通 / 容灾切换 / 异常）。
    pub tone: StatusTone,
}

/// 当前 Agent / 全量窗口内实时请求追踪的聚合遥测指标。
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct TraceTelemetrySummary {
    /// 窗口内总请求数。
    pub request_count: usize,
    /// 成功完成且未触发容灾回退的请求数。
    pub success_count: usize,
    /// 触发多跳容灾 / 备选切换（但最终成功）的请求数。
    pub fallback_count: usize,
    /// 最终状态异常或 HTTP >= 400 的请求数。
    pub error_count: usize,
    /// 总输入 Token（按网关口径已计入 `cache_read` 与 `cache_write`）。
    pub total_input: u64,
    /// 未命中缓存的新鲜输入 Token（`total_input - total_cache_read`）。
    pub uncached_input: u64,
    /// 命中的提示词缓存读取 Token。
    pub total_cache_read: u64,
    /// 写入提示词缓存的 Token。
    pub total_cache_write: u64,
    /// 生成侧 Token（取 `output_tokens` 与 `reasoning_tokens` 最大覆盖值）。
    pub total_generated: u64,
    /// 推理思考 Token（子集）。
    pub total_reasoning: u64,
    /// 总吞吐 Token（`total_input + total_generated`）。
    pub total_tokens: u64,
    /// Cache 命中率（`total_cache_read / total_input`，无输入 Token 时为 `None`）。
    pub cache_hit_ratio: Option<f32>,
    /// 有效首字延迟 P50（毫秒）。
    pub p50_ttft_ms: Option<u64>,
    /// 有效首字延迟 P95（毫秒）。
    pub p95_ttft_ms: Option<u64>,
    /// 请求最终成功率（`0.0..=1.0`，无请求时为 `None`）。
    pub success_ratio: Option<f32>,
    /// 最近最多 24 次请求的延迟/状态脉冲序列（按时间从旧到新左→右排列）。
    pub recent_impulses: Vec<TraceImpulse>,
}

/// 将 Token 数量格式化为紧凑可读的单值（如 `0`、`842`、`12.4k`、`1.28M`）。
pub(crate) fn format_compact_tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    }
}

/// 聚合同批 [`TraceRow`] 的 Token 吞吐、Cache 命中率、TTFT 分位与路由健康度。
pub(crate) fn summarize_trace_telemetry(rows: &[TraceRow]) -> TraceTelemetrySummary {
    let mut summary = TraceTelemetrySummary {
        request_count: rows.len(),
        ..TraceTelemetrySummary::default()
    };
    if rows.is_empty() {
        return summary;
    }

    let mut ttft_samples: Vec<u64> = Vec::with_capacity(rows.len());
    for row in rows {
        // 与请求列表行尾的状态位同一口径：错误 / 故障转移 / 完成。
        match DesktopModel::trace_final_status_tone(row) {
            StatusTone::Err => summary.error_count += 1,
            StatusTone::Warn => summary.fallback_count += 1,
            StatusTone::Live | StatusTone::Neutral => summary.success_count += 1,
        }

        let cache_r = row.cache_read_tokens.unwrap_or(0);
        let cache_w = row.cache_write_tokens.unwrap_or(0);
        let eff_in = row.input_tokens.unwrap_or(0).max(cache_r);
        let out = row.output_tokens.unwrap_or(0);
        let rsn = row.reasoning_tokens.unwrap_or(0);
        let eff_gen = out.max(rsn);

        summary.total_input = summary.total_input.saturating_add(eff_in);
        summary.total_cache_read = summary.total_cache_read.saturating_add(cache_r);
        summary.total_cache_write = summary.total_cache_write.saturating_add(cache_w);
        summary.total_generated = summary.total_generated.saturating_add(eff_gen);
        summary.total_reasoning = summary.total_reasoning.saturating_add(rsn);

        if let Some(ms) = row.ttft_ms.filter(|&v| v > 0) {
            ttft_samples.push(ms);
        }
    }

    summary.uncached_input = summary.total_input.saturating_sub(summary.total_cache_read);
    summary.total_tokens = summary.total_input.saturating_add(summary.total_generated);
    summary.cache_hit_ratio = (summary.total_input > 0)
        .then(|| (summary.total_cache_read as f32 / summary.total_input as f32).clamp(0.0, 1.0));
    summary.success_ratio = Some(
        (summary.request_count.saturating_sub(summary.error_count) as f32
            / summary.request_count as f32)
            .clamp(0.0, 1.0),
    );

    if !ttft_samples.is_empty() {
        ttft_samples.sort_unstable();
        let last = ttft_samples.len() - 1;
        summary.p50_ttft_ms = Some(ttft_samples[last / 2]);
        summary.p95_ttft_ms = Some(ttft_samples[(last * 95) / 100]);
    }

    // traces 列表默认按时间倒序（最新在前），取前 MAX_IMPULSES 条并反转为从旧到新。
    let mut ordered: Vec<&TraceRow> = rows.iter().take(MAX_IMPULSES).collect();
    ordered.sort_by_key(|r| r.started_at_ms);
    let peak_ms = ordered
        .iter()
        .map(|r| r.ttft_ms.unwrap_or(r.total_ms).max(1))
        .max()
        .unwrap_or(1)
        .max(1);
    summary.recent_impulses = ordered
        .into_iter()
        .map(|row| {
            let val = row.ttft_ms.unwrap_or(row.total_ms).max(1) as f32;
            let height_ratio = (val / peak_ms as f32).clamp(0.18, 1.0);
            let tone = DesktopModel::trace_final_status_tone(row);
            TraceImpulse { height_ratio, tone }
        })
        .collect();

    summary
}

pub(super) fn render_telemetry_deck(
    summary: &TraceTelemetrySummary,
    available_width: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let avail_px = f32::from(available_width);
    let two_by_two = avail_px > 0.0 && avail_px < 760.0;
    let compact_4col = !two_by_two && avail_px > 0.0 && avail_px < 1120.0;
    let cell_px = if two_by_two {
        tokens.spacing.lg
    } else if compact_4col {
        tokens.spacing.md
    } else {
        tokens.spacing.xl
    };

    let total_token_str = format_compact_tokens(summary.total_tokens);
    let cache_share = if summary.total_tokens > 0 {
        (summary.total_cache_read as f32 / summary.total_tokens as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let uncached_share = if summary.total_tokens > 0 {
        (summary.uncached_input as f32 / summary.total_tokens as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let gen_share = if summary.total_tokens > 0 {
        (summary.total_generated as f32 / summary.total_tokens as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let (in_label, out_label, reason_label) = if compact_4col {
        ("入", "出", "推")
    } else {
        ("输入", "输出", "推理")
    };
    let mut token_parts = vec![
        (in_label, format_compact_tokens(summary.total_input)),
        (out_label, format_compact_tokens(summary.total_generated)),
    ];
    if summary.total_reasoning > 0 {
        token_parts.push((reason_label, format_compact_tokens(summary.total_reasoning)));
    }
    let kv_gap = if compact_4col {
        tokens.spacing.sm
    } else {
        tokens.spacing.md
    };
    let kv_group = |parts: Vec<(&'static str, String, Hsla)>| {
        h_flex()
            .min_w_0()
            .overflow_hidden()
            .items_baseline()
            .gap(kv_gap)
            .children(parts.into_iter().map(|(key, value, color)| {
                h_flex()
                    .flex_shrink_0()
                    .items_baseline()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(key),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(color)
                            .zp_text(tokens.typography.label, &fonts)
                            .zp_tabular_nums()
                            .child(value),
                    )
            }))
    };
    let token_breakdown = kv_group(
        token_parts
            .into_iter()
            .map(|(k, v)| (k, v, c.ink_2))
            .collect(),
    );

    let cache_pct_str = summary
        .cache_hit_ratio
        .map_or_else(|| "—".to_string(), |r| format!("{:.1}%", r * 100.0));
    let (fb_label, err_label) = if compact_4col {
        ("转移", "错")
    } else {
        ("故障转移", "错误")
    };
    let p50_str = summary
        .p50_ttft_ms
        .map_or_else(|| "—".to_string(), |ms| compact_latency_ms(ms as u32));
    let p95_sub = kv_group(vec![(
        "P95",
        summary
            .p95_ttft_ms
            .map_or_else(|| "—".to_string(), |ms| compact_latency_ms(ms as u32)),
        c.ink_2,
    )]);
    let outcome_counts = kv_group(vec![
        ("完成", summary.success_count.to_string(), c.ink_2),
        (
            fb_label,
            summary.fallback_count.to_string(),
            if summary.fallback_count > 0 {
                c.warn_fg
            } else {
                c.ink_2
            },
        ),
        (
            err_label,
            summary.error_count.to_string(),
            if summary.error_count > 0 {
                c.err_fg
            } else {
                c.ink_2
            },
        ),
    ]);

    let health_pct_str = summary
        .success_ratio
        .map_or_else(|| "—".to_string(), |r| format!("{:.1}%", r * 100.0));
    // 聚合读数保持中性色，异常只染在旁边的“故障转移 N”“错误 N”上。
    let health_color = if summary.request_count > 0 {
        c.ink
    } else {
        c.ink_3
    };

    let impulses = summary.recent_impulses.clone();
    let impulse_count = impulses.len().min(MAX_IMPULSES);
    let impulse_canvas = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scale = window.scale_factor().max(1.0);
            let snap = |v: f32| (v * scale).round() / scale;
            let origin_x = f32::from(bounds.origin.x);
            let bottom_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height);
            let max_h = f32::from(bounds.size.height).max(4.0);
            let bar_w = 2.0_f32;
            let pitch = 4.0_f32;
            let count = impulses.len().min(MAX_IMPULSES);
            let offset = MAX_IMPULSES.saturating_sub(count);

            for slot in 0..MAX_IMPULSES {
                let x = snap(origin_x + (slot as f32) * pitch);
                if slot < offset {
                    let h = 2.0_f32;
                    let y = snap(bottom_y - h);
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(y)), size(px(bar_w), px(h))),
                        c.line,
                    ));
                } else {
                    let imp = impulses[slot - offset];
                    let h = (imp.height_ratio * max_h).max(2.0);
                    let y = snap(bottom_y - h);
                    let bar_color = match imp.tone {
                        StatusTone::Err => c.err,
                        StatusTone::Warn => c.warn,
                        StatusTone::Live => c.live,
                        StatusTone::Neutral => c.ink_3,
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(y)), size(px(bar_w), px(h))),
                        bar_color,
                    ));
                }
            }
        },
    )
    .w(px_to_rems((MAX_IMPULSES as f32) * 4.0 - 2.0))
    .h(px_to_rems(12.0))
    .flex_shrink_0();

    let col_tokens = v_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h_full()
        .px(cell_px)
        .py(tokens.spacing.sm)
        .border_r_1()
        .border_color(c.line)
        .justify_between()
        .child(
            div()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("Token 吞吐"),
        )
        .child(
            h_flex()
                .items_baseline()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(if summary.total_tokens > 0 {
                            c.ink
                        } else {
                            c.ink_3
                        })
                        .zp_text(DECK_VALUE_ROLE, &fonts)
                        .zp_tabular_nums()
                        .child(total_token_str),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("tokens"),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .h(tokens.spacing.xs)
                        .bg(c.line)
                        .when(cache_share > 0.0, |el| {
                            el.child(div().h_full().w(relative(cache_share)).bg(c.ink_3))
                        })
                        .when(uncached_share > 0.0, |el| {
                            el.child(div().h_full().w(relative(uncached_share)).bg(c.line_strong))
                        })
                        .when(gen_share > 0.0, |el| {
                            el.child(div().h_full().w(relative(gen_share)).bg(c.ink))
                        }),
                )
                .child(token_breakdown),
        );

    let col_cache = v_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h_full()
        .px(cell_px)
        .py(tokens.spacing.sm)
        .when(!two_by_two, |el| el.border_r_1().border_color(c.line))
        .justify_between()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .whitespace_nowrap()
                        .flex_shrink_0()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("缓存命中率"),
                )
                .when(!compact_4col, |el| {
                    el.child(kv_group(vec![
                        (
                            "读取",
                            format_compact_tokens(summary.total_cache_read),
                            c.ink_2,
                        ),
                        (
                            "写入",
                            format_compact_tokens(summary.total_cache_write),
                            c.ink_2,
                        ),
                    ]))
                }),
        )
        .child(
            h_flex()
                .w_full()
                .items_baseline()
                .justify_between()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(if summary.cache_hit_ratio.is_some() {
                            c.ink
                        } else {
                            c.ink_3
                        })
                        .zp_text(DECK_VALUE_ROLE, &fonts)
                        .zp_tabular_nums()
                        .child(cache_pct_str),
                )
                .when(compact_4col, |el| {
                    let mut parts = vec![(
                        "读",
                        format_compact_tokens(summary.total_cache_read),
                        c.ink_2,
                    )];
                    if summary.total_cache_write > 0 {
                        parts.push((
                            "写",
                            format_compact_tokens(summary.total_cache_write),
                            c.ink_2,
                        ));
                    }
                    el.child(kv_group(parts))
                }),
        )
        .child(
            VernierScaleView::optional("rt-cache-hit-vernier", summary.cache_hit_ratio)
                .tick_count(if compact_4col { 16 } else { 24 })
                .major_every(if compact_4col { 4 } else { 6 })
                .tone(VernierTone::Quota),
        );

    let col_ttft = v_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h_full()
        .px(cell_px)
        .py(tokens.spacing.sm)
        .border_r_1()
        .border_color(c.line)
        .justify_between()
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .whitespace_nowrap()
                        .flex_shrink_0()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("首字延迟 P50"),
                )
                .child(p95_sub),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_color(if summary.p50_ttft_ms.is_some() {
                    c.ink
                } else {
                    c.ink_3
                })
                .zp_text(DECK_VALUE_ROLE, &fonts)
                .zp_tabular_nums()
                .child(p50_str),
        )
        // 竖条是最近若干次请求的首字延迟，颜色是该次请求的最终状态；写明范围，免得被读成 P50 的刻度。
        .child(
            h_flex()
                .min_w_0()
                .overflow_hidden()
                .items_end()
                .gap(tokens.spacing.sm)
                .child(impulse_canvas)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("最近 {impulse_count} 次")),
                ),
        );

    let col_health = v_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h_full()
        .px(cell_px)
        .py(tokens.spacing.sm)
        .justify_between()
        .child(
            div()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("路由健康"),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_color(health_color)
                .zp_text(DECK_VALUE_ROLE, &fonts)
                .zp_tabular_nums()
                .child(health_pct_str),
        )
        .child(outcome_counts);

    if two_by_two {
        v_flex()
            .id("rt-telemetry-deck")
            .w_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .child(
                h_flex()
                    .w_full()
                    .h(px_to_rems(84.0))
                    .border_b_1()
                    .border_color(c.line)
                    .child(col_tokens)
                    .child(col_cache),
            )
            .child(
                h_flex()
                    .w_full()
                    .h(px_to_rems(84.0))
                    .child(col_ttft)
                    .child(col_health),
            )
            .into_any_element()
    } else {
        h_flex()
            .id("rt-telemetry-deck")
            .w_full()
            .h(px_to_rems(DECK_HEIGHT_PX))
            .flex_shrink_0()
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .child(col_tokens)
            .child(col_cache)
            .child(col_ttft)
            .child(col_health)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_trace(id: &str, started_at_ms: u64) -> TraceRow {
        TraceRow {
            request_id: id.into(),
            started_at_ms,
            kind: "inference".into(),
            agent: "claude".into(),
            key_id: None,
            target: "claude-sonnet-4-6".into(),
            protocol: Some("anthropic".into()),
            upstream_protocol: Some("openai".into()),
            translated: false,
            translation_warnings: Vec::new(),
            actual_model: Some("claude-sonnet-4-6".into()),
            served_model: None,
            reasoning_effort: None,
            provider: "anthropic".into(),
            status: 200,
            ttft_ms: Some(40),
            total_ms: 400,
            input_tokens: Some(1_000),
            output_tokens: Some(200),
            reasoning_tokens: None,
            reasoning_observed: false,
            cache_read_tokens: Some(600),
            cache_write_tokens: Some(100),
            stop_reason: Some("end_turn".into()),
            error_summary: None,
            chain: "anthropic".into(),
            hops: vec![zenpie_api::TraceHop::default()],
            cross_zone_fallback: false,
            linked: true,
            ..TraceRow::default()
        }
    }

    #[test]
    fn summarize_trace_telemetry_handles_empty_slice_without_nan_or_div_zero() {
        let s = summarize_trace_telemetry(&[]);
        assert_eq!(s.request_count, 0);
        assert_eq!(s.total_tokens, 0);
        assert_eq!(s.cache_hit_ratio, None);
        assert_eq!(s.p50_ttft_ms, None);
        assert_eq!(s.p95_ttft_ms, None);
        assert_eq!(s.success_ratio, None);
        assert!(s.recent_impulses.is_empty());
        assert_eq!(format_compact_tokens(0), "0");
        assert_eq!(format_compact_tokens(12_800), "12.8k");
        assert_eq!(format_compact_tokens(1_250_000), "1.25M");
    }

    #[test]
    fn summarize_trace_telemetry_computes_tokens_cache_hit_ttft_and_health() {
        let r1 = base_trace("req_1", 300);

        let mut r2 = base_trace("req_2", 200);
        r2.input_tokens = Some(500);
        r2.cache_read_tokens = Some(800); // guard if cache_read > raw input_tokens
        r2.output_tokens = Some(300);
        r2.reasoning_tokens = Some(120);
        r2.ttft_ms = Some(120);
        r2.hops = vec![
            zenpie_api::TraceHop::default(),
            zenpie_api::TraceHop::default(),
        ]; // fallback

        let mut r3 = base_trace("req_3", 100);
        r3.input_tokens = Some(200);
        r3.cache_read_tokens = None;
        r3.cache_write_tokens = None;
        r3.output_tokens = None;
        r3.ttft_ms = Some(320);
        r3.status = 502;
        r3.error_summary = Some("upstream 502".into());

        let s = summarize_trace_telemetry(&[r1, r2, r3]);
        assert_eq!(s.request_count, 3);
        assert_eq!(s.success_count, 1);
        assert_eq!(s.fallback_count, 1);
        assert_eq!(s.error_count, 1);
        // total_input = 1000 + max(500, 800) + 200 = 2000; cache_read = 600 + 800 = 1400
        assert_eq!(s.total_input, 2_000);
        assert_eq!(s.total_cache_read, 1_400);
        assert_eq!(s.uncached_input, 600);
        assert_eq!(s.total_generated, 500);
        assert_eq!(s.total_reasoning, 120);
        assert_eq!(s.total_tokens, 2_500);
        assert!((s.cache_hit_ratio.expect("cache hit ratio") - 0.7).abs() < 1e-4);
        assert_eq!(s.p50_ttft_ms, Some(120));
        assert_eq!(s.p95_ttft_ms, Some(120)); // index (2 * 95) / 100 = 1
        assert!((s.success_ratio.expect("success ratio") - (2.0 / 3.0)).abs() < 1e-4);
        // Impulses ordered oldest -> newest (r3 -> r2 -> r1)
        assert_eq!(s.recent_impulses.len(), 3);
        assert_eq!(s.recent_impulses[0].tone, StatusTone::Err);
        assert_eq!(s.recent_impulses[1].tone, StatusTone::Warn);
        assert_eq!(s.recent_impulses[2].tone, StatusTone::Neutral);
    }

    #[test]
    fn summarize_trace_telemetry_counts_inline_recovered_hop_as_fallback() {
        let mut r = base_trace("req_retry", 100);
        r.hops = vec![zenpie_api::TraceHop {
            target: "provider".into(),
            status: Some(429),
            outcome: "failed".into(),
            ..Default::default()
        }];
        let s = summarize_trace_telemetry(&[r]);
        assert_eq!(s.error_count, 0);
        assert_eq!(s.fallback_count, 1);
        assert_eq!(s.success_ratio, Some(1.0));
    }
}
