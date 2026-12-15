//! 上下文窗口构成分析卡片（纯 CPUI 原生绘制，零外部图表库）。
//!
//! 嵌入 `ui/usage/trace_drawer.rs` 请求详情抽屉，展示：
//! - **上下文占用** 标题、已用/窗口上限与四档健康状态胶囊；
//! - **提示词缓存** 堆叠进度条（缓存读取 / 缓存写入 / 新输入 + 命中率）；
//! - **面积图（Squarified Treemap，`share^0.35` 视觉缓动 + 45° 斜线空闲窗口）** 与
//!   **20×20 华夫格** 双视图切换与指针悬停/点击交互（算法与原语在 `context_card_viz.rs`）；
//! - **8 分区语义图例筛选条**；
//! - **按占比缩放的明细条目列表**，点击单条按需拉取并展开已脱敏提示词预览片段。

use std::cmp::Reverse;

use cpui::{CursorIcon, Rect, Sizing, Ui};
use cpui_icons::IconName;
pub(crate) use zenpie_api::{
    ContextBreakdownDto, ContextItemDto, ContextPartDto, ContextPreviewSectionDto,
};

use super::context_card_viz::{
    compute_waffle_grid, context_health, hit_test_waffle, layout_squarified_treemap,
    paint_treemap_canvas, paint_waffle_canvas, part_meta,
};
use super::format_token_count;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mono_chip, mono_text, pointer_on_hover, segmented_control,
    state_layer_hover, status_pill, tonal_section, weight,
};

#[cfg(test)]
std::thread_local! {
    static TEST_ITEM_ROW_BOUNDS: std::cell::RefCell<std::collections::BTreeMap<(String, String), Rect>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
    static TEST_RENDERED_PREVIEW: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 面积图画布高度（逻辑像素）。
const TREEMAP_HEIGHT_PX: f32 = 196.0;
/// 20×10 全宽华夫格画布高度（逻辑像素，每格约 21×21px）。
const WAFFLE_HEIGHT_PX: f32 = 256.0;

/// 预览异步加载状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum ContextPreviewState {
    #[default]
    Idle,
    Loading,
    Unavailable(String),
    Loaded(Vec<ContextPreviewSectionDto>),
}

/// 可视化切换模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ContextVizMode {
    #[default]
    Treemap,
    Waffle,
}

/// 由 `TraceDrawer` 持有的上下文卡片交互状态（切换选中请求时调用 `reset_for_request`）。
#[derive(Debug, Clone, Default)]
pub(crate) struct ContextCardState {
    pub(crate) request_id: String,
    pub(crate) viz_mode: ContextVizMode,
    pub(crate) selected_kind: Option<String>,
    pub(crate) hovered_kind: Option<String>,
    pub(crate) expanded_item: Option<(String, String)>,
    pub(crate) preview: ContextPreviewState,
}

impl ContextCardState {
    pub(crate) fn reset_for_request(&mut self, request_id: &str) {
        if self.request_id != request_id {
            self.request_id = request_id.to_string();
            self.selected_kind = None;
            self.hovered_kind = None;
            self.expanded_item = None;
            self.preview = ContextPreviewState::Idle;
        }
    }
}

/// 渲染一帧上下文卡片后上报给上层抽屉的异步动作。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ContextCardOutcome {
    /// 需要向网关拉取 `GET /api/v1/usage/traces/{request_id}/preview` 时为 `Some((req_id, kind, item))`。
    pub(crate) fetch_preview: Option<(String, Option<String>, Option<String>)>,
}

/// 渲染卡片所需的只读输入上下文。
pub(crate) struct ContextCardInput<'a> {
    pub(crate) request_id: &'a str,
    pub(crate) breakdown: &'a ContextBreakdownDto,
    pub(crate) context_window: Option<u64>,
    pub(crate) input_tokens: Option<u64>,
    pub(crate) cache_read_tokens: Option<u64>,
    pub(crate) cache_write_tokens: Option<u64>,
}

fn render_prompt_cache_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    input_tokens: u64,
    cache_read: u64,
    cache_write: u64,
) {
    let denom = input_tokens
        .max(cache_read.saturating_add(cache_write))
        .max(1);
    let read_frac = (cache_read as f32 / denom as f32).clamp(0.0, 1.0);
    let write_frac = (cache_write as f32 / denom as f32).clamp(0.0, 1.0 - read_frac);
    let hit_pct = (read_frac * 100.0).round() as u32;
    let uncached = denom.saturating_sub(cache_read.saturating_add(cache_write));
    let ok_col = c(p.ok);
    let warn_col = c(p.warn);
    let track_col = c(p.surface_container_high);

    ui.column().w_fill().gap(6.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "提示词缓存").font_weight(weight(600));
                label(
                    ui,
                    type_scale::SUB,
                    if hit_pct >= 50 {
                        p.ok
                    } else {
                        p.text_secondary
                    },
                    format!("命中 {hit_pct}%"),
                )
                .tabular_nums(true);
            });

        ui.column().w_fill().h(8.0).children(|ui| {
            ui.canvas(Sizing::FILL, Sizing::FILL)
                .aria_label("提示词缓存分布条")
                .paint(|painter| {
                    let (w, h) = painter.size();
                    painter.rounded(Rect::new(0.0, 0.0, w, h), 4.0, track_col);
                    let rw = (w * read_frac).max(if cache_read > 0 { 4.0 } else { 0.0 });
                    if rw > 0.5 {
                        painter.rounded(Rect::new(0.0, 0.0, rw.min(w), h), 4.0, ok_col);
                    }
                    let ww = (w * write_frac).max(if cache_write > 0 { 4.0 } else { 0.0 });
                    if ww > 0.5 && rw < w {
                        painter.rounded(Rect::new(rw, 0.0, ww.min(w - rw), h), 4.0, warn_col);
                    }
                });
        });

        ui.row()
            .w_fill()
            .flex_wrap()
            .gap(10.0)
            .items_center()
            .children(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    format!("缓存读取 {}", format_token_count(cache_read)),
                )
                .tabular_nums(true);
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    format!("缓存写入 {}", format_token_count(cache_write)),
                )
                .tabular_nums(true);
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    format!("新输入 {}", format_token_count(uncached)),
                )
                .tabular_nums(true);
            });
    });
}

fn format_item_tag(item: &ContextItemDto) -> Option<String> {
    if item.tag.is_empty() {
        return (item.n > 1).then(|| format!("×{}", item.n));
    }
    let base = match item.tag.as_str() {
        "mcp" => "MCP",
        "read" => "读取",
        "shell" => "命令",
        "result" => "输出",
        "turn" => "轮次",
        "turns" => "历史轮次",
        "compacted" => "已压缩",
        "reminder" => "提醒",
        "project" => "项目",
        "user" => "全局",
        "local" => "本地",
        "image" => "图片",
        "document" => "文档",
        "more" => "其余",
        other => other,
    };
    if item.n > 1 {
        Some(format!("{base} ×{}", item.n))
    } else {
        Some(base.to_string())
    }
}

fn render_expanded_preview(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ContextCardState,
    kind: &str,
    item_name: &str,
) {
    ui.column()
        .w_fill()
        .p(10.0)
        .rounded(8.0)
        .bg(c(p.surface_container_low))
        .border(1.0, c_alpha(p.hairline, 0.85))
        .gap(8.0)
        .children(|ui| match &state.preview {
            ContextPreviewState::Idle | ContextPreviewState::Loading => {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    "正在从内存缓存加载脱敏提示词预览…",
                );
            }
            ContextPreviewState::Unavailable(msg) => {
                label(ui, type_scale::CAPTION, p.text_secondary, msg);
            }
            ContextPreviewState::Loaded(sections) => {
                let mut matched_any = false;
                for sec in sections
                    .iter()
                    .filter(|s| s.kind == kind && s.item_name == item_name)
                {
                    matched_any = true;
                    for pc in &sec.pieces {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                let role = if pc.role.is_empty() {
                                    "fragment"
                                } else {
                                    pc.role.as_str()
                                };
                                mono_chip(ui, p, role);
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    format!("{} 字节", pc.size),
                                )
                                .tabular_nums(true);
                            });
                        if pc.role == "sealed" {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!("[加密思考块 · {} 字节]", pc.size),
                            );
                        } else {
                            #[cfg(test)]
                            TEST_RENDERED_PREVIEW
                                .with(|slot| slot.borrow_mut().push(pc.text.clone()));
                            mono_text(ui, p.text_primary, &pc.text)
                                .w_fill()
                                .selectable();
                        }
                    }
                }
                if !matched_any {
                    #[cfg(test)]
                    TEST_RENDERED_PREVIEW
                        .with(|slot| slot.borrow_mut().push("<empty_preview>".into()));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "该条目暂无内存预览片段（可能超出截断预算或已随易失缓存滚动清理）。",
                    );
                }
            }
        });
}

/// 渲染上下文窗口分析卡片（嵌入 `trace_drawer.rs`）。
pub(crate) fn render_context_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    input: &ContextCardInput<'_>,
    state: &mut ContextCardState,
) -> ContextCardOutcome {
    state.reset_for_request(input.request_id);
    let mut outcome = ContextCardOutcome::default();
    let bd = input.breakdown;
    let dark = p.is_dark();

    let used_tokens = bd.tokens.max(input.input_tokens.unwrap_or(0));
    let window = input.context_window.unwrap_or(0);
    let (health_status, health_label, used_ratio) = context_health(used_tokens, window);
    let used_pct_str = if window > 0 {
        format!("{:.0}%", used_ratio * 100.0)
    } else {
        "—".into()
    };

    let cache_read = input.cache_read_tokens.unwrap_or(0);
    let cache_write = input.cache_write_tokens.unwrap_or(0);
    let has_cache = cache_read > 0 || cache_write > 0;

    let selected_copy = state.selected_kind.clone();
    let hovered_copy = state.hovered_kind.clone();
    let viz_mode = state.viz_mode;
    let parts = &bd.parts;

    let mut canvas_rect = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut canvas_hovered = false;
    let mut canvas_clicked = false;
    let mut waffle_cells: Vec<String> = Vec::new();
    let mut next_viz_mode = viz_mode;

    tonal_section(ui, p).p(14.0).gap(12.0).children(|ui| {
        // 1. 头部：上下文占用 + 健康状态 + 视图切换（面积图 / 华夫格）
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(8.0).children(|ui| {
                    ui.icon(IconName::Layers)
                        .size(14.0)
                        .text_color(c(p.text_secondary));
                    label(ui, type_scale::GROUP, p.text_primary, "上下文占用")
                        .font_weight(weight(600));
                    if window > 0 {
                        status_pill(
                            ui,
                            p,
                            health_status,
                            format!("{health_label} · {used_pct_str}"),
                        );
                    }
                });
                let cur_idx = usize::from(viz_mode == ContextVizMode::Waffle);
                if let Some(picked) = segmented_control(ui, p, &["面积图", "华夫格"], cur_idx)
                {
                    next_viz_mode = if picked == 0 {
                        ContextVizMode::Treemap
                    } else {
                        ContextVizMode::Waffle
                    };
                }
            });

        // 占用数值副标题行
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .children(|ui| {
                let cap_str = if window > 0 {
                    format!(
                        "{} / {} Token",
                        format_token_count(used_tokens),
                        format_token_count(window)
                    )
                } else {
                    format!("{} Token", format_token_count(used_tokens))
                };
                label(ui, type_scale::SUB, p.text_primary, cap_str)
                    .font_weight(weight(600))
                    .tabular_nums(true);
                if bd.turns > 0 {
                    mono_chip(ui, p, format!("{} 轮对话", bd.turns));
                }
                mono_chip(
                    ui,
                    p,
                    if bd.counted {
                        "已按真实用量校准"
                    } else {
                        "客户端估算"
                    },
                );
                if bd.held {
                    mono_chip(ui, p, "服务端上下文延续");
                }
            });

        // 2. 提示词缓存条
        if has_cache {
            hairline_h(ui, p);
            render_prompt_cache_bar(
                ui,
                p,
                input.input_tokens.unwrap_or(used_tokens),
                cache_read,
                cache_write,
            );
        }

        // 3. 原生 CPUI Painter 面积图 / 20×20 华夫格
        let canvas_h = match next_viz_mode {
            ContextVizMode::Treemap => TREEMAP_HEIGHT_PX,
            ContextVizMode::Waffle => WAFFLE_HEIGHT_PX,
        };
        if next_viz_mode == ContextVizMode::Waffle {
            waffle_cells = compute_waffle_grid(parts, used_tokens, input.context_window);
        }
        ui.column()
            .w_fill()
            .h(canvas_h)
            .rounded(8.0)
            .bg(c_alpha(p.canvas, if dark { 0.45 } else { 0.72 }))
            .border(1.0, c_alpha(p.hairline, 0.85))
            .p(4.0)
            .children(|ui| {
                let resp = ui
                    .canvas(Sizing::FILL, Sizing::FILL)
                    .aria_label("上下文构成可视化画布")
                    .paint(|painter| {
                        let (w, h) = painter.size();
                        match next_viz_mode {
                            ContextVizMode::Treemap => {
                                let tiles = layout_squarified_treemap(
                                    Rect::new(0.0, 0.0, w, h),
                                    parts,
                                    used_tokens,
                                    input.context_window,
                                );
                                paint_treemap_canvas(
                                    painter,
                                    p,
                                    &tiles,
                                    selected_copy.as_deref(),
                                    hovered_copy.as_deref(),
                                );
                            }
                            ContextVizMode::Waffle => {
                                paint_waffle_canvas(
                                    painter,
                                    p,
                                    &waffle_cells,
                                    selected_copy.as_deref(),
                                    hovered_copy.as_deref(),
                                );
                            }
                        }
                    });
                canvas_rect = resp.rect();
                canvas_hovered = resp.hovered();
                canvas_clicked = resp.clicked();
            });

        // 3b. 画布下方一行聚焦提示 / 容量说明条
        let focus_kind = hovered_copy.as_deref().or(selected_copy.as_deref());
        if let Some(part) = focus_kind.and_then(|fk| parts.iter().find(|pt| pt.kind == fk)) {
            let (name_zh, hex) = part_meta(&part.kind, dark);
            let used_share = (part.tokens as f64 / used_tokens.max(1) as f64) * 100.0;
            let detail = if window > 0 {
                let win_share = (part.tokens as f64 / window as f64) * 100.0;
                format!(
                    "{} Token · 占已用 {used_share:.1}% · 占窗口 {win_share:.1}%",
                    format_token_count(part.tokens)
                )
            } else {
                format!(
                    "{} Token · 占已用 {used_share:.1}%",
                    format_token_count(part.tokens)
                )
            };
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .children(|ui| {
                    ui.row().size(8.0, 8.0).rounded_full().bg(c(hex));
                    label(ui, type_scale::CAPTION, p.text_primary, name_zh)
                        .font_weight(weight(600));
                    label(ui, type_scale::CAPTION, p.text_secondary, detail).tabular_nums(true);
                });
        } else {
            label(
                ui,
                type_scale::CAPTION,
                p.text_tertiary,
                "每格约占 0.5% 窗口容量 · 悬停或点击色块筛选分区明细",
            );
        }

        // 4. 语义色图例 & 分区筛选芯片
        let hover_bg = state_layer_hover(p, false);
        ui.row()
            .w_fill()
            .flex_wrap()
            .gap(6.0)
            .items_center()
            .children(|ui| {
                let all_active = state.selected_kind.is_none();
                let (_, all_resp) = ui
                    .row()
                    .px(8.0)
                    .py(3.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .bg(if all_active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container_high)
                    })
                    .when(!all_active, |r| r.hover(|s| s.bg(hover_bg)))
                    .items_center()
                    .children_with_response(|ui| {
                        label(
                            ui,
                            type_scale::CAPTION,
                            if all_active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            "全部",
                        )
                        .font_weight(weight(if all_active {
                            600
                        } else {
                            500
                        }));
                    });
                pointer_on_hover(ui, &all_resp);
                if all_resp.clicked() {
                    state.selected_kind = None;
                }

                for part in parts.iter().filter(|pt| pt.tokens > 0) {
                    let (name_zh, hex) = part_meta(&part.kind, dark);
                    let pct = (part.tokens as f32 / used_tokens.max(1) as f32) * 100.0;
                    let active = state.selected_kind.as_deref() == Some(part.kind.as_str());
                    let (_, resp) = ui
                        .row()
                        .px(8.0)
                        .py(3.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .bg(if active {
                            c_alpha(hex, if dark { 0.28 } else { 0.16 })
                        } else {
                            c(p.surface_container_high)
                        })
                        .when(active, |r| r.border(1.0, c_alpha(hex, 0.72)))
                        .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .gap(5.0)
                        .children_with_response(|ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(hex));
                            label(ui, type_scale::CAPTION, p.text_primary, name_zh)
                                .font_weight(weight(if active { 600 } else { 500 }));
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                format!("{} · {:.0}%", format_token_count(part.tokens), pct),
                            )
                            .tabular_nums(true);
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        state.selected_kind = (!active).then(|| part.kind.clone());
                    }
                }
            });

        // 5. 按占比缩放的明细条目列表 + 点击展开脱敏提示词预览
        let mut flat_items: Vec<(&str, &ContextItemDto, u64)> = Vec::new();
        for part in parts {
            if let Some(ref filter_kind) = state.selected_kind
                && &part.kind != filter_kind
            {
                continue;
            }
            let denom = if state.selected_kind.is_some() {
                part.tokens.max(1)
            } else {
                used_tokens.max(1)
            };
            for item in &part.items {
                if item.tokens > 0 {
                    flat_items.push((part.kind.as_str(), item, denom));
                }
            }
        }
        if state.selected_kind.is_none() {
            flat_items.sort_by_key(|a| Reverse(a.1.tokens));
            flat_items.truncate(20);
        }

        if !flat_items.is_empty() {
            hairline_h(ui, p);
            ui.column().w_fill().gap(4.0).children(|ui| {
                for (kind, item, denom) in flat_items {
                    let (_, hex) = part_meta(kind, dark);
                    let ratio = (item.tokens as f32 / denom as f32).clamp(0.02, 1.0);
                    let pct = (item.tokens as f32 / used_tokens.max(1) as f32) * 100.0;
                    let is_expanded = state
                        .expanded_item
                        .as_ref()
                        .is_some_and(|(k, n)| k == kind && n == &item.name);
                    let tag_label = format_item_tag(item);

                    let (_, row_resp) = ui
                        .column()
                        .w_fill()
                        .rounded(6.0)
                        .bg(c_alpha(
                            hex,
                            if is_expanded {
                                if dark { 0.18 } else { 0.12 }
                            } else if dark {
                                0.08
                            } else {
                                0.05
                            },
                        ))
                        .hover(|s| s.bg(state_layer_hover(p, false)))
                        .px(9.0)
                        .py(6.0)
                        .gap(4.0)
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
                                        .flex_wrap()
                                        .items_center()
                                        .gap(6.0)
                                        .children(|ui| {
                                            ui.icon(if is_expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .size(12.0)
                                            .text_color(c(p.text_tertiary));
                                            ui.row().size(6.0, 6.0).rounded_full().bg(c(hex));
                                            if matches!(
                                                kind,
                                                "tools" | "files" | "results" | "memory"
                                            ) {
                                                mono_text(ui, p.text_primary, &item.name);
                                            } else {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_primary,
                                                    &item.name,
                                                );
                                            }
                                            if let Some(ref tg) = tag_label {
                                                mono_chip(ui, p, tg);
                                            }
                                        });
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        format!("{} ({pct:.1}%)", format_token_count(item.tokens)),
                                    )
                                    .tabular_nums(true);
                                });

                            ui.column().w_fill().h(3.0).children(|ui| {
                                let bar_col = c_alpha(hex, if dark { 0.78 } else { 0.72 });
                                let bg_col = c_alpha(p.hairline, 0.45);
                                ui.canvas(Sizing::FILL, Sizing::FILL)
                                    .aria_label("条目占比条")
                                    .paint(|painter| {
                                        let (bw, bh) = painter.size();
                                        painter.rounded(Rect::new(0.0, 0.0, bw, bh), 1.5, bg_col);
                                        painter.rounded(
                                            Rect::new(0.0, 0.0, (bw * ratio).max(3.0), bh),
                                            1.5,
                                            bar_col,
                                        );
                                    });
                            });
                        });
                    pointer_on_hover(ui, &row_resp);
                    #[cfg(test)]
                    TEST_ITEM_ROW_BOUNDS.with(|slot| {
                        slot.borrow_mut()
                            .insert((kind.to_string(), item.name.clone()), row_resp.rect());
                    });
                    if row_resp.clicked() {
                        if is_expanded {
                            state.expanded_item = None;
                        } else {
                            state.expanded_item = Some((kind.to_string(), item.name.clone()));
                            if matches!(state.preview, ContextPreviewState::Idle) {
                                state.preview = ContextPreviewState::Loading;
                                // Hydrate the full request preview cache once (`kind = None,
                                // item_name = None`) so clicking any subsequent turn/item in the
                                // same request resolves locally from `state.preview`.
                                outcome.fetch_preview =
                                    Some((input.request_id.to_string(), None, None));
                            }
                        }
                    }

                    if is_expanded {
                        render_expanded_preview(ui, p, state, kind, &item.name);
                    }
                }
            });
        }
    });

    state.viz_mode = next_viz_mode;

    // 画布指针悬停与点击命中测试
    let hit_kind = if canvas_hovered
        && canvas_rect.w > 2.0
        && canvas_rect.h > 2.0
        && let Some((px, py)) = ui.pointer()
    {
        match state.viz_mode {
            ContextVizMode::Treemap => {
                let tiles = layout_squarified_treemap(
                    canvas_rect,
                    parts,
                    used_tokens,
                    input.context_window,
                );
                tiles
                    .into_iter()
                    .find(|t| {
                        !t.is_free
                            && px >= t.rect.x
                            && px <= t.rect.x + t.rect.w
                            && py >= t.rect.y
                            && py <= t.rect.y + t.rect.h
                    })
                    .map(|t| t.kind)
            }
            ContextVizMode::Waffle => hit_test_waffle(canvas_rect, px, py, &waffle_cells),
        }
    } else {
        None
    };

    if hit_kind.is_some() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if state.hovered_kind != hit_kind {
        state.hovered_kind = hit_kind.clone();
        ui.request_repaint();
    }
    if canvas_clicked && let Some(clicked_kind) = hit_kind {
        state.selected_kind =
            (state.selected_kind.as_deref() != Some(clicked_kind.as_str())).then_some(clicked_kind);
        ui.request_repaint();
    }

    outcome
}

#[cfg(test)]
mod tests {
    use cpui::{App, Context, Offscreen, Theme, Ui};
    use zenpie_api::{PromptPieceDto, TracePreviewDto};

    use super::*;
    use crate::tokens::LIGHT;
    use crate::ui::state::usage_state::LiveUsageState;

    struct ContextCardHarness {
        request_id: String,
        breakdown: ContextBreakdownDto,
        usage: LiveUsageState,
        captured_fetches: Vec<(String, Option<String>, Option<String>)>,
    }

    impl App for ContextCardHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let input = ContextCardInput {
                request_id: &self.request_id,
                breakdown: &self.breakdown,
                context_window: Some(128_000),
                input_tokens: Some(4_000),
                cache_read_tokens: Some(1_000),
                cache_write_tokens: Some(0),
            };
            ui.column().fill().p(16.0).children(|ui| {
                let outcome = render_context_card(ui, &LIGHT, &input, &mut self.usage.context_card);
                if let Some(req) = outcome.fetch_preview {
                    self.captured_fetches.push(req);
                }
            });
        }
    }

    fn click_item_row(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut ContextCardHarness,
        kind: &str,
        item_name: &str,
    ) {
        let rect = TEST_ITEM_ROW_BOUNDS.with(|slot| {
            slot.borrow()
                .get(&(kind.to_string(), item_name.to_string()))
                .copied()
                .unwrap_or_else(|| panic!("missing row bounds for ({kind:?}, {item_name:?})"))
        });
        assert!(
            rect.w > 10.0 && rect.h > 10.0,
            "degenerate row bounds {rect:?} for ({kind:?}, {item_name:?})"
        );
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(target, app);
        ctx.input.released = false;
        ctx.frame(target, app);
    }

    #[core::prelude::v1::test]
    fn clicking_first_then_second_item_hydrates_full_request_preview_cache() {
        TEST_ITEM_ROW_BOUNDS.with(|s| s.borrow_mut().clear());
        TEST_RENDERED_PREVIEW.with(|s| s.borrow_mut().clear());

        let mut app = ContextCardHarness {
            request_id: "req_multi_turn".into(),
            breakdown: ContextBreakdownDto {
                tokens: 4_000,
                counted: true,
                held: false,
                turns: 2,
                parts: vec![ContextPartDto {
                    kind: "chat".into(),
                    tokens: 4_000,
                    items: vec![
                        ContextItemDto {
                            name: "第 1 轮".into(),
                            tag: "turn".into(),
                            n: 1,
                            tokens: 1_800,
                        },
                        ContextItemDto {
                            name: "第 2 轮".into(),
                            tag: "turn".into(),
                            n: 1,
                            tokens: 2_200,
                        },
                    ],
                }],
            },
            usage: LiveUsageState::default(),
            captured_fetches: Vec::new(),
        };

        let mut target = Offscreen::new(560.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        // 1. Clicking item 1 must request the FULL request preview (`None, None`), never filtered
        //    to only item 1.
        click_item_row(&mut ctx, &mut target, &mut app, "chat", "第 1 轮");
        assert_eq!(
            app.captured_fetches,
            vec![("req_multi_turn".into(), None, None)]
        );
        assert_eq!(
            app.usage.context_card.expanded_item,
            Some(("chat".into(), "第 1 轮".into()))
        );
        assert_eq!(app.usage.context_card.preview, ContextPreviewState::Loading);

        // 2. Simulate full request preview arriving with sections for BOTH turns.
        app.usage.apply_trace_preview(
            "req_multi_turn",
            Ok(TracePreviewDto {
                available: true,
                reason: None,
                sections: vec![
                    ContextPreviewSectionDto {
                        kind: "chat".into(),
                        item_name: "第 1 轮".into(),
                        pieces: vec![PromptPieceDto {
                            role: "user".into(),
                            name: String::new(),
                            text: "first turn prompt snippet".into(),
                            size: 25,
                        }],
                        ..ContextPreviewSectionDto::default()
                    },
                    ContextPreviewSectionDto {
                        kind: "chat".into(),
                        item_name: "第 2 轮".into(),
                        pieces: vec![PromptPieceDto {
                            role: "user".into(),
                            name: String::new(),
                            text: "second turn prompt snippet".into(),
                            size: 26,
                        }],
                        ..ContextPreviewSectionDto::default()
                    },
                ],
                ..TracePreviewDto::default()
            }),
        );
        TEST_RENDERED_PREVIEW.with(|s| s.borrow_mut().clear());
        ctx.frame(&mut target, &mut app);
        let texts_turn1 = TEST_RENDERED_PREVIEW.with(|s| s.borrow().clone());
        assert_eq!(
            texts_turn1,
            vec!["first turn prompt snippet".to_string()],
            "turn 1 must render its preview snippet without empty placeholder"
        );

        // 3. Clicking item 2 in the same request resolves locally from the full cache with zero
        //    refetch and displays item 2's snippet cleanly (never empty placeholder).
        click_item_row(&mut ctx, &mut target, &mut app, "chat", "第 2 轮");
        assert_eq!(
            app.captured_fetches.len(),
            1,
            "second item click must reuse cached request preview without refetching"
        );
        assert_eq!(
            app.usage.context_card.expanded_item,
            Some(("chat".into(), "第 2 轮".into()))
        );
        TEST_RENDERED_PREVIEW.with(|s| s.borrow_mut().clear());
        ctx.frame(&mut target, &mut app);
        let texts_turn2 = TEST_RENDERED_PREVIEW.with(|s| s.borrow().clone());
        assert_eq!(
            texts_turn2,
            vec!["second turn prompt snippet".to_string()],
            "turn 2 must render its preview snippet from the cached request preview"
        );
    }
}
