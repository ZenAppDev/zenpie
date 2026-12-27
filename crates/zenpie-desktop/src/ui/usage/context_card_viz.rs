use super::context_card::ContextPartDto;
use crate::ui::components::{c, c_alpha};
use cpui::{Color, Font, FontWeight, Painter, Rect};
use desktop_model::pages::Status;
use desktop_model::tokens::Palette;

pub const TREEMAP_EASE_EXP: f32 = 0.35;
pub const WAFFLE_COLS: usize = 20;
pub const WAFFLE_ROWS: usize = 10;
pub const WAFFLE_CELLS: usize = WAFFLE_COLS * WAFFLE_ROWS;
pub const WAFFLE_GAP_PX: f32 = 3.0;
pub const HATCH_STEP_PX: f32 = 8.0;

pub fn part_meta(kind: &str, dark: bool) -> (&'static str, u32) {
    let pick = |d: u32, l: u32| if dark { d } else { l };
    match kind {
        "system" => ("系统提示词", pick(0x60A5FA, 0x2563EB)),
        "tools" => ("工具定义", pick(0xA78BFA, 0x7C3AED)),
        "skills" => ("技能清单", pick(0x2DD4BF, 0x0D9488)),
        "memory" => ("指令记忆", pick(0xFBBF24, 0xD97706)),
        "files" => ("读取文件", pick(0x34D399, 0x059669)),
        "results" => ("工具输出", pick(0xFB923C, 0xEA580C)),
        "chat" => ("对话历史", pick(0x38BDF8, 0x0284C7)),
        "upstream" => ("上游开销", pick(0xF472B6, 0xDB2777)),
        "free" => ("空闲窗口", pick(0x334155, 0xCBD5E1)),
        _ => ("其他", pick(0x94A3B8, 0x64748B)),
    }
}

pub fn context_health(used: u64, window: u64) -> (Status, &'static str, f32) {
    if window == 0 {
        return (Status::Idle, "未知窗口", 0.0);
    }
    let ratio = (used as f64 / window as f64).clamp(0.0, 1.0) as f32;
    let pct = ratio * 100.0;
    let (st, text) = if pct >= 90.0 {
        (Status::Error, "接近上限")
    } else if pct >= 75.0 {
        (Status::Warn, "偏高")
    } else if pct >= 50.0 {
        (Status::Idle, "适中")
    } else {
        (Status::Ok, "健康")
    };
    (st, text, ratio)
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreemapTile {
    pub kind: String,
    pub tokens: u64,
    pub share_pct: f32,
    pub rect: Rect,
    pub is_free: bool,
}

pub fn layout_squarified_treemap(
    bounds: Rect,
    parts: &[ContextPartDto],
    used_tokens: u64,
    context_window: Option<u64>,
) -> Vec<TreemapTile> {
    if bounds.w <= 2.0 || bounds.h <= 2.0 {
        return Vec::new();
    }
    let positive: Vec<&ContextPartDto> = parts.iter().filter(|p| p.tokens > 0).collect();
    let total_used = used_tokens.max(positive.iter().map(|p| p.tokens).sum());
    if total_used == 0 {
        return vec![TreemapTile {
            kind: "free".into(),
            tokens: context_window.unwrap_or(0),
            share_pct: 100.0,
            rect: bounds,
            is_free: true,
        }];
    }
    let window = context_window.unwrap_or(total_used).max(total_used);
    let free_tokens = window.saturating_sub(total_used);
    let used_ratio = (total_used as f32 / window as f32).clamp(0.05, 1.0);
    let (used_rect, free_rect) = if free_tokens > 0 && used_ratio < 0.995 {
        let gap = 2.0f32;
        let uw = ((bounds.w - gap) * used_ratio).clamp(24.0, (bounds.w - gap - 18.0).max(24.0));
        (
            Rect::new(bounds.x, bounds.y, uw, bounds.h),
            Some(Rect::new(
                bounds.x + uw + gap,
                bounds.y,
                (bounds.w - uw - gap).max(0.0),
                bounds.h,
            )),
        )
    } else {
        (bounds, None)
    };
    let mut weighted: Vec<_> = positive
        .into_iter()
        .map(|p| {
            (
                p,
                (p.tokens as f32 / total_used as f32)
                    .max(1e-6)
                    .powf(TREEMAP_EASE_EXP),
            )
        })
        .collect();
    weighted.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.kind.cmp(&b.0.kind)));
    let wsum = weighted.iter().map(|(_, w)| *w).sum::<f32>().max(1e-6);
    let area = used_rect.w * used_rect.h;
    let items: Vec<_> = weighted
        .into_iter()
        .map(|(p, w)| (p, (w / wsum) * area))
        .collect();
    let mut tiles = Vec::with_capacity(items.len() + 1);
    squarify_into(&items, used_rect, total_used, &mut tiles);
    if let Some(fr) = free_rect
        && fr.w > 1.0
        && fr.h > 1.0
    {
        tiles.push(TreemapTile {
            kind: "free".into(),
            tokens: free_tokens,
            share_pct: (free_tokens as f32 / window as f32) * 100.0,
            rect: fr,
            is_free: true,
        });
    }
    tiles
}

pub fn worst_aspect_ratio(row_areas: &[f32], short_side: f32) -> f32 {
    let sum: f32 = row_areas.iter().sum();
    if row_areas.is_empty() || short_side <= 0.0 || sum <= 0.0 {
        return f32::INFINITY;
    }
    let (s2, a2) = (short_side * short_side, sum * sum);
    row_areas
        .iter()
        .filter(|&&a| a > 0.0)
        .fold(0.0f32, |w, &a| w.max((s2 * a / a2).max(a2 / (s2 * a))))
}

pub fn squarify_into(
    items: &[(&ContextPartDto, f32)],
    mut rem: Rect,
    total_used: u64,
    out: &mut Vec<TreemapTile>,
) {
    let mut idx = 0usize;
    while idx < items.len() && rem.w > 0.5 && rem.h > 0.5 {
        let short = rem.w.min(rem.h);
        let (mut row, mut areas) = (vec![items[idx]], vec![items[idx].1]);
        idx += 1;
        while idx < items.len() {
            let cur = worst_aspect_ratio(&areas, short);
            areas.push(items[idx].1);
            if worst_aspect_ratio(&areas, short) <= cur {
                row.push(items[idx]);
                idx += 1;
            } else {
                areas.pop();
                break;
            }
        }
        let row_sum: f32 = areas.iter().sum();
        let horiz = rem.w >= rem.h;
        let strip = (row_sum / if horiz { rem.h } else { rem.w }.max(1.0)).min(if horiz {
            rem.w
        } else {
            rem.h
        });
        let mut cursor = if horiz { rem.y } else { rem.x };
        let limit = if horiz { rem.y + rem.h } else { rem.x + rem.w };
        for (i, (part, area)) in row.iter().enumerate() {
            let span = if i + 1 == row.len() {
                (limit - cursor).max(0.0)
            } else {
                (area / strip.max(1.0)).min(limit - cursor)
            };
            let rect = if horiz {
                Rect::new(rem.x, cursor, strip, span)
            } else {
                Rect::new(cursor, rem.y, span, strip)
            };
            out.push(TreemapTile {
                kind: part.kind.clone(),
                tokens: part.tokens,
                share_pct: (part.tokens as f32 / total_used.max(1) as f32) * 100.0,
                rect,
                is_free: false,
            });
            cursor += span;
        }
        rem = if horiz {
            Rect::new(rem.x + strip, rem.y, (rem.w - strip).max(0.0), rem.h)
        } else {
            Rect::new(rem.x, rem.y + strip, rem.w, (rem.h - strip).max(0.0))
        };
    }
}

pub fn compute_waffle_grid(
    parts: &[ContextPartDto],
    used_tokens: u64,
    context_window: Option<u64>,
) -> Vec<String> {
    let positive: Vec<&ContextPartDto> = parts.iter().filter(|p| p.tokens > 0).collect();
    let sum_parts: u64 = positive.iter().map(|p| p.tokens).sum();
    let total_used = used_tokens.max(sum_parts);
    if total_used == 0 || positive.is_empty() {
        return vec!["free".to_string(); WAFFLE_CELLS];
    }
    let window = context_window.unwrap_or(total_used).max(total_used);
    let occupied = (((total_used as f64 / window as f64) * WAFFLE_CELLS as f64)
        .round()
        .clamp(1.0, WAFFLE_CELLS as f64) as usize)
        .max(positive.len())
        .min(WAFFLE_CELLS);
    let exact: Vec<f64> = positive
        .iter()
        .map(|p| (p.tokens as f64 / sum_parts.max(1) as f64) * occupied as f64)
        .collect();
    let mut quotas: Vec<(&str, usize, f64)> = if exact.iter().all(|&e| e >= 1.0) {
        positive
            .iter()
            .zip(exact)
            .map(|(p, e)| (p.kind.as_str(), e.floor() as usize, e.fract()))
            .collect()
    } else {
        let rem = occupied.saturating_sub(positive.len());
        let excess: Vec<f64> = exact.iter().map(|&e| (e - 1.0).max(0.0)).collect();
        let ex_sum: f64 = excess.iter().sum();
        positive
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let add = if rem == 0 {
                    0.0
                } else if ex_sum > 0.0 {
                    excess[i] / ex_sum * rem as f64
                } else {
                    p.tokens as f64 / sum_parts.max(1) as f64 * rem as f64
                };
                (p.kind.as_str(), 1 + add.floor() as usize, add.fract())
            })
            .collect()
    };
    let assigned: usize = quotas.iter().map(|(_, n, _)| *n).sum();
    let mut order: Vec<usize> = (0..quotas.len()).collect();
    order.sort_by(|&a, &b| quotas[b].2.total_cmp(&quotas[a].2).then_with(|| a.cmp(&b)));
    for idx in order.into_iter().take(occupied.saturating_sub(assigned)) {
        quotas[idx].1 += 1;
    }
    let mut cells = Vec::with_capacity(WAFFLE_CELLS);
    for (kind, count, _) in quotas {
        cells.extend(std::iter::repeat_n(
            kind.to_string(),
            count.min(WAFFLE_CELLS - cells.len()),
        ));
    }
    cells.resize(WAFFLE_CELLS, "free".to_string());
    cells
}

pub fn paint_hatched_rect(painter: &mut Painter<'_>, rect: Rect, stroke: Color) {
    let (x0, y0, x1, y1) = (
        rect.x + 1.0,
        rect.y + 1.0,
        rect.x + rect.w - 1.0,
        rect.y + rect.h - 1.0,
    );
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (w, h, mut d) = (x1 - x0, y1 - y0, -(y1 - y0));
    while d < w + h {
        let (t0, t1) = ((-d).max(0.0), (w - d).min(h));
        if t1 > t0 {
            painter.line((x0 + d + t0, y0 + t0), (x0 + d + t1, y0 + t1), 1.0, stroke);
        }
        d += HATCH_STEP_PX;
    }
}

pub fn paint_treemap_canvas(
    painter: &mut Painter<'_>,
    p: &Palette,
    tiles: &[TreemapTile],
    selected_kind: Option<&str>,
    hovered_kind: Option<&str>,
) {
    let dark = p.is_dark();
    let label_font = Font::ui(11.0);
    let mut bold_font = Font::ui(11.0);
    bold_font.weight = FontWeight(600);
    for tile in tiles {
        let r = Rect::new(
            tile.rect.x + 1.5,
            tile.rect.y + 1.5,
            (tile.rect.w - 3.0).max(1.0),
            (tile.rect.h - 3.0).max(1.0),
        );
        if tile.is_free {
            painter.rounded(
                r,
                6.0,
                c_alpha(p.surface_container_high, if dark { 0.45 } else { 0.65 }),
            );
            paint_hatched_rect(
                painter,
                r,
                c_alpha(p.text_tertiary, if dark { 0.22 } else { 0.18 }),
            );
            if r.w >= 54.0 && r.h >= 24.0 {
                let txt = format!("空闲 {:.0}%", tile.share_pct);
                let tw = painter.measure(label_font, &txt);
                if tw + 10.0 <= r.w {
                    painter.text(
                        label_font,
                        (r.x + (r.w - tw) * 0.5, r.y + r.h * 0.5 - 6.0),
                        &txt,
                        c(p.text_tertiary),
                    );
                }
            }
            continue;
        }
        let is_sel = selected_kind == Some(tile.kind.as_str());
        let is_hov = hovered_kind == Some(tile.kind.as_str());
        let dimmed = selected_kind.is_some() && !is_sel;
        let (name_zh, hex) = part_meta(&tile.kind, dark);
        painter.rounded(
            r,
            6.0,
            c_alpha(
                hex,
                if dimmed {
                    0.32
                } else if is_hov || is_sel {
                    0.96
                } else {
                    0.84
                },
            ),
        );
        if is_sel || is_hov {
            painter.line(
                (r.x + 4.0, r.y + 1.0),
                (r.x + r.w - 4.0, r.y + 1.0),
                1.5,
                c_alpha(if dark { 0xFFFFFF } else { 0x0F172A }, 0.65),
            );
        }
        let fg = Color::hex(0xFFFFFF).alpha(if dimmed { 0.65 } else { 0.98 });
        if r.w >= 46.0 && r.h >= 22.0 && painter.measure(bold_font, name_zh) + 10.0 <= r.w {
            let show_pct = r.h >= 38.0;
            let ty = if show_pct {
                r.y + 8.0
            } else {
                r.y + (r.h - 12.0) * 0.5
            };
            painter.text(bold_font, (r.x + 7.0, ty), name_zh, fg);
            if show_pct {
                let pct = format!("{:.0}%", tile.share_pct);
                if painter.measure(label_font, &pct) + 10.0 <= r.w {
                    painter.text(label_font, (r.x + 7.0, ty + 14.0), &pct, fg.alpha(0.86));
                }
            }
        }
    }
}

pub fn waffle_geometry(rect: Rect) -> (f32, f32, f32, f32, f32) {
    let (cols, rows) = (WAFFLE_COLS as f32, WAFFLE_ROWS as f32);
    let cell = ((rect.w - WAFFLE_GAP_PX * (cols - 1.0)) / cols)
        .min((rect.h - WAFFLE_GAP_PX * (rows - 1.0)) / rows)
        .max(2.0);
    let (gw, gh) = (
        cell * cols + WAFFLE_GAP_PX * (cols - 1.0),
        cell * rows + WAFFLE_GAP_PX * (rows - 1.0),
    );
    (
        cell,
        gw,
        gh,
        rect.x + (rect.w - gw).max(0.0) * 0.5,
        rect.y + (rect.h - gh).max(0.0) * 0.5,
    )
}

pub fn paint_waffle_canvas(
    painter: &mut Painter<'_>,
    p: &Palette,
    cells: &[String],
    selected_kind: Option<&str>,
    hovered_kind: Option<&str>,
) {
    let (w, h) = painter.size();
    if w <= 8.0 || h <= 8.0 {
        return;
    }
    let dark = p.is_dark();
    let (cell, _, _, ox, oy) = waffle_geometry(Rect::new(0.0, 0.0, w, h));
    let radius = (cell * 0.24).min(4.5);
    let free_col = c_alpha(p.surface_container_high, if dark { 0.62 } else { 0.88 });
    for (idx, kind) in cells.iter().take(WAFFLE_CELLS).enumerate() {
        let (x, y) = (
            ox + (idx % WAFFLE_COLS) as f32 * (cell + WAFFLE_GAP_PX),
            oy + (idx / WAFFLE_COLS) as f32 * (cell + WAFFLE_GAP_PX),
        );
        let color = if kind == "free" {
            free_col
        } else {
            let (_, hex) = part_meta(kind, dark);
            let alpha = if hovered_kind == Some(kind.as_str()) {
                1.0
            } else if selected_kind.is_none() || selected_kind == Some(kind.as_str()) {
                0.90
            } else {
                0.26
            };
            c_alpha(hex, alpha)
        };
        painter.rounded(Rect::new(x, y, cell, cell), radius, color);
    }
}

pub fn hit_test_waffle(rect: Rect, px: f32, py: f32, cells: &[String]) -> Option<String> {
    let (cell, gw, gh, ox, oy) = waffle_geometry(rect);
    if px < ox || py < oy || px > ox + gw || py > oy + gh {
        return None;
    }
    let (col, row) = (
        ((px - ox) / (cell + WAFFLE_GAP_PX)).floor() as usize,
        ((py - oy) / (cell + WAFFLE_GAP_PX)).floor() as usize,
    );
    (col < WAFFLE_COLS && row < WAFFLE_ROWS)
        .then(|| cells.get(row * WAFFLE_COLS + col))
        .flatten()
        .filter(|k| k.as_str() != "free")
        .cloned()
}
