use super::context_card_viz::{
    compute_waffle_grid, context_health, hit_test_waffle, layout_squarified_treemap,
    paint_treemap_canvas, paint_waffle_canvas, part_meta,
};
use super::format_token_count;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, hairline_h, label, mono_chip, mono_text, pointer_on_hover,
    progress_bar, segmented_control, state_layer_hover, status_pill, surface_card, weight,
};
use cpui::{CursorIcon, Rect, Sizing, Ui};
use cpui_icons::IconName;
use std::cmp::Reverse;
pub use zenpie_api::{
    ContextBreakdownDto, ContextItemDto, ContextPartDto, ContextPreviewSectionDto,
};

pub const TREEMAP_HEIGHT_PX: f32 = 196.0;
pub const WAFFLE_HEIGHT_PX: f32 = 256.0;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum ContextPreviewState {
    #[default]
    Idle,
    Loading,
    Unavailable(String),
    Loaded(Vec<ContextPreviewSectionDto>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ContextVizMode {
    #[default]
    Treemap,
    Waffle,
}

#[derive(Debug, Clone, Default)]
pub struct ContextCardState {
    pub request_id: String,
    pub viz_mode: ContextVizMode,
    pub selected_kind: Option<String>,
    pub hovered_kind: Option<String>,
    pub expanded_item: Option<(String, String)>,
    pub preview: ContextPreviewState,
}

impl ContextCardState {
    pub fn reset_for_request(&mut self, request_id: &str) {
        if self.request_id != request_id {
            self.request_id = request_id.to_string();
            self.selected_kind = None;
            self.hovered_kind = None;
            self.expanded_item = None;
            self.preview = ContextPreviewState::Idle;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextCardOutcome {
    pub fetch_preview: Option<(String, Option<String>, Option<String>)>,
}

pub struct ContextCardInput<'a> {
    pub request_id: &'a str,
    pub breakdown: &'a ContextBreakdownDto,
    pub context_window: Option<u64>,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

pub fn render_prompt_cache_bar(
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
    let (ok_col, warn_col, track_col) = (c(p.ok), c(p.warn), c(p.surface_container_high));

    ui.column().w_fill().gap(6.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .show(|ui| {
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
        ui.column().w_fill().h(8.0).show(|ui| {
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
            .show(|ui| {
                for (lbl, v, col) in [
                    ("缓存读取", cache_read, p.text_secondary),
                    ("缓存写入", cache_write, p.text_secondary),
                    ("新输入", uncached, p.text_tertiary),
                ] {
                    label(
                        ui,
                        type_scale::CAPTION,
                        col,
                        format!("{lbl} {}", format_token_count(v)),
                    )
                    .tabular_nums(true);
                }
            });
    });
}

pub fn format_item_tag(item: &ContextItemDto) -> Option<String> {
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
    Some(if item.n > 1 {
        format!("{base} ×{}", item.n)
    } else {
        base.to_string()
    })
}

pub fn render_expanded_preview(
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
        .show(|ui| match &state.preview {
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
                let mut matched = false;
                for sec in sections
                    .iter()
                    .filter(|s| s.kind == kind && s.item_name == item_name)
                {
                    matched = true;
                    for pc in &sec.pieces {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .show(|ui| {
                                mono_chip(
                                    ui,
                                    p,
                                    if pc.role.is_empty() {
                                        "fragment"
                                    } else {
                                        pc.role.as_str()
                                    },
                                );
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
                            mono_text(ui, p.text_primary, &pc.text)
                                .w_fill()
                                .selectable();
                        }
                    }
                }
                if !matched {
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

pub fn render_context_card(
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
    let (cache_read, cache_write) = (
        input.cache_read_tokens.unwrap_or(0),
        input.cache_write_tokens.unwrap_or(0),
    );
    let (selected_copy, hovered_copy, parts) = (
        state.selected_kind.clone(),
        state.hovered_kind.clone(),
        &bd.parts,
    );
    let (mut canvas_rect, mut canvas_hovered, mut canvas_clicked) =
        (Rect::new(0.0, 0.0, 0.0, 0.0), false, false);
    let mut waffle_cells = Vec::new();
    let mut next_viz_mode = state.viz_mode;

    surface_card(ui, p).p(14.0).gap(12.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                ui.row().items_center().gap(8.0).show(|ui| {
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
                            format!("{health_label} · {:.0}%", used_ratio * 100.0),
                        );
                    }
                });
                if let Some(picked) = segmented_control(
                    ui,
                    p,
                    &["面积图", "华夫格"],
                    usize::from(state.viz_mode == ContextVizMode::Waffle),
                ) {
                    next_viz_mode = if picked == 0 {
                        ContextVizMode::Treemap
                    } else {
                        ContextVizMode::Waffle
                    };
                }
            });

        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .show(|ui| {
                let cap = if window > 0 {
                    format!(
                        "{} / {} Token",
                        format_token_count(used_tokens),
                        format_token_count(window)
                    )
                } else {
                    format!("{} Token", format_token_count(used_tokens))
                };
                label(ui, type_scale::SUB, p.text_primary, cap)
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

        if cache_read > 0 || cache_write > 0 {
            hairline_h(ui, p);
            render_prompt_cache_bar(
                ui,
                p,
                input.input_tokens.unwrap_or(used_tokens),
                cache_read,
                cache_write,
            );
        }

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
            .show(|ui| {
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
                            ContextVizMode::Waffle => paint_waffle_canvas(
                                painter,
                                p,
                                &waffle_cells,
                                selected_copy.as_deref(),
                                hovered_copy.as_deref(),
                            ),
                        }
                    });
                (canvas_rect, canvas_hovered, canvas_clicked) =
                    (resp.rect(), resp.hovered(), resp.clicked());
            });

        let focus_kind = hovered_copy.as_deref().or(selected_copy.as_deref());
        if let Some(part) = focus_kind.and_then(|fk| parts.iter().find(|pt| pt.kind == fk)) {
            let (name_zh, hex) = part_meta(&part.kind, dark);
            let used_s = (part.tokens as f64 / used_tokens.max(1) as f64) * 100.0;
            let detail = if window > 0 {
                format!(
                    "{} Token · 占已用 {used_s:.1}% · 占窗口 {:.1}%",
                    format_token_count(part.tokens),
                    (part.tokens as f64 / window as f64) * 100.0
                )
            } else {
                format!(
                    "{} Token · 占已用 {used_s:.1}%",
                    format_token_count(part.tokens)
                )
            };
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .show(|ui| {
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

        let hover_bg = state_layer_hover(p, false);
        ui.row()
            .w_fill()
            .flex_wrap()
            .gap(6.0)
            .items_center()
            .show(|ui| {
                let all_active = state.selected_kind.is_none();
                let (_, all_resp) = ui
                    .row()
                    .px(8.0)
                    .py(3.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .bg(c(if all_active {
                        p.primary_container
                    } else {
                        p.surface_container_high
                    }))
                    .when(!all_active, |r| r.hover(|s| s.bg(hover_bg)))
                    .items_center()
                    .show_with_response(|ui| {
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
                        .show_with_response(|ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(hex));
                            label(ui, type_scale::CAPTION, p.text_primary, name_zh)
                                .font_weight(weight(if active { 600 } else { 500 }));
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                format!("{} · {pct:.0}%", format_token_count(part.tokens)),
                            )
                            .tabular_nums(true);
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        state.selected_kind = (!active).then(|| part.kind.clone());
                    }
                }
            });

        let mut flat_items: Vec<(&str, &ContextItemDto, u64)> = parts
            .iter()
            .filter(|pt| state.selected_kind.as_ref().is_none_or(|fk| &pt.kind == fk))
            .flat_map(|pt| {
                let denom = if state.selected_kind.is_some() {
                    pt.tokens
                } else {
                    used_tokens
                }
                .max(1);
                pt.items
                    .iter()
                    .filter(|i| i.tokens > 0)
                    .map(move |i| (pt.kind.as_str(), i, denom))
            })
            .collect();
        if state.selected_kind.is_none() {
            flat_items.sort_by_key(|a| Reverse(a.1.tokens));
            flat_items.truncate(20);
        }
        if !flat_items.is_empty() {
            hairline_h(ui, p);
            ui.column().w_fill().gap(4.0).show(|ui| {
                for (kind, item, denom) in flat_items {
                    let (_, hex) = part_meta(kind, dark);
                    let ratio = (item.tokens as f32 / denom as f32).clamp(0.02, 1.0);
                    let pct = (item.tokens as f32 / used_tokens.max(1) as f32) * 100.0;
                    let is_expanded = state
                        .expanded_item
                        .as_ref()
                        .is_some_and(|(k, n)| k == kind && n == &item.name);
                    let bg_a = if is_expanded {
                        if dark { 0.18 } else { 0.12 }
                    } else if dark {
                        0.08
                    } else {
                        0.05
                    };
                    let (_, row_resp) = ui
                        .column()
                        .w_fill()
                        .rounded(6.0)
                        .bg(c_alpha(hex, bg_a))
                        .hover(|s| s.bg(state_layer_hover(p, false)))
                        .px(9.0)
                        .py(6.0)
                        .gap(4.0)
                        .show_with_response(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .flex_wrap()
                                        .items_center()
                                        .gap(6.0)
                                        .show(|ui| {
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
                                            if let Some(tg) = format_item_tag(item) {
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
                            progress_bar(ui, p, ratio, hex, 3.0);
                        });
                    pointer_on_hover(ui, &row_resp);
                    if row_resp.clicked() {
                        if is_expanded {
                            state.expanded_item = None;
                        } else {
                            state.expanded_item = Some((kind.to_string(), item.name.clone()));
                            if matches!(state.preview, ContextPreviewState::Idle) {
                                state.preview = ContextPreviewState::Loading;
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
    let hit_kind = if canvas_hovered
        && canvas_rect.w > 2.0
        && canvas_rect.h > 2.0
        && let Some((px, py)) = ui.pointer()
    {
        match state.viz_mode {
            ContextVizMode::Treemap => {
                layout_squarified_treemap(canvas_rect, parts, used_tokens, input.context_window)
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
