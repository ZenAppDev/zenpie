//! 上下文窗口可视化算法与 CPUI 原生 `Painter` 绘制原语（供 `context_card.rs` 复用）。
//!
//! - 8 分区浅/深色语义色板与健康档位判定；
//! - `share^0.35` 幂次缓动 + Bruls-Huizing-van Wijk Squarified Treemap 布局；
//! - 数学裁剪 45° 斜线空闲窗口绘制；
//! - 全宽 20×10（200 格）Hamilton 最大余数华夫格分配（保证非零分区至少 1 格可见）与指针命中测试。

use cpui::{Color, Font, FontWeight, Painter, Rect};

use super::context_card::ContextPartDto;
use crate::pages::Status;
use crate::tokens::Palette;
use crate::ui::components::{c, c_alpha};

/// 面积图 `share^0.35` 缓动指数（防止小占比分类被大段对话压成不可见细线）。
const TREEMAP_EASE_EXP: f32 = 0.35;
/// 华夫格列数与行数（全宽 20 列 × 10 行 = 200 格，每格约占 0.5% 窗口容量）。
pub(super) const WAFFLE_COLS: usize = 20;
pub(super) const WAFFLE_ROWS: usize = 10;
pub(super) const WAFFLE_CELLS: usize = WAFFLE_COLS * WAFFLE_ROWS;
const WAFFLE_GAP_PX: f32 = 3.0;
/// 斜线阴影步距（逻辑像素）。
const HATCH_STEP_PX: f32 = 8.0;

/// 分区中文标签与浅/深色主题语义色（`0xRRGGBB`）。
pub(crate) fn part_meta(kind: &str, dark: bool) -> (&'static str, u32) {
    match kind {
        "system" => ("系统提示词", if dark { 0x60A5FA } else { 0x2563EB }),
        "tools" => ("工具定义", if dark { 0xA78BFA } else { 0x7C3AED }),
        "skills" => ("技能清单", if dark { 0x2DD4BF } else { 0x0D9488 }),
        "memory" => ("指令记忆", if dark { 0xFBBF24 } else { 0xD97706 }),
        "files" => ("读取文件", if dark { 0x34D399 } else { 0x059669 }),
        "results" => ("工具输出", if dark { 0xFB923C } else { 0xEA580C }),
        "chat" => ("对话历史", if dark { 0x38BDF8 } else { 0x0284C7 }),
        "upstream" => ("上游开销", if dark { 0xF472B6 } else { 0xDB2777 }),
        "free" => ("空闲窗口", if dark { 0x334155 } else { 0xCBD5E1 }),
        _ => ("其他", if dark { 0x94A3B8 } else { 0x64748B }),
    }
}

/// 计算上下文窗口健康档位与中文标签。
pub(crate) fn context_health(used: u64, window: u64) -> (Status, &'static str, f32) {
    if window == 0 {
        return (Status::Idle, "未知窗口", 0.0);
    }
    let ratio = (used as f64 / window as f64).clamp(0.0, 1.0) as f32;
    let pct = ratio * 100.0;
    let (status, text) = if pct >= 90.0 {
        (Status::Error, "接近上限")
    } else if pct >= 75.0 {
        (Status::Warn, "偏高")
    } else if pct >= 50.0 {
        (Status::Idle, "适中")
    } else {
        (Status::Ok, "健康")
    };
    (status, text, ratio)
}

/// Squarified Treemap 布局输出矩形单元。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TreemapTile {
    pub(crate) kind: String,
    pub(crate) tokens: u64,
    pub(crate) share_pct: f32,
    pub(crate) rect: Rect,
    pub(crate) is_free: bool,
}

/// 按 `share^0.35` 幂次缓动 + Bruls-Huizing-van Wijk 算法计算 Squarified Treemap。
pub(crate) fn layout_squarified_treemap(
    bounds: Rect,
    parts: &[ContextPartDto],
    used_tokens: u64,
    context_window: Option<u64>,
) -> Vec<TreemapTile> {
    if bounds.w <= 2.0 || bounds.h <= 2.0 {
        return Vec::new();
    }
    let positive: Vec<&ContextPartDto> = parts.iter().filter(|p| p.tokens > 0).collect();
    let sum_parts: u64 = positive.iter().map(|p| p.tokens).sum();
    let total_used = used_tokens.max(sum_parts);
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
        let used_w = ((bounds.w - gap) * used_ratio).clamp(24.0, (bounds.w - gap - 18.0).max(24.0));
        let u = Rect::new(bounds.x, bounds.y, used_w, bounds.h);
        let f = Rect::new(
            bounds.x + used_w + gap,
            bounds.y,
            (bounds.w - used_w - gap).max(0.0),
            bounds.h,
        );
        (u, Some(f))
    } else {
        (bounds, None)
    };

    let mut weighted: Vec<(&ContextPartDto, f32)> = positive
        .into_iter()
        .map(|p| {
            let share = (p.tokens as f32 / total_used as f32).max(1e-6);
            (p, share.powf(TREEMAP_EASE_EXP))
        })
        .collect();
    weighted.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.kind.cmp(&b.0.kind))
    });

    let weight_sum: f32 = weighted.iter().map(|(_, w)| *w).sum();
    let total_area = used_rect.w * used_rect.h;
    let items: Vec<(&ContextPartDto, f32)> = weighted
        .into_iter()
        .map(|(p, w)| (p, (w / weight_sum.max(1e-6)) * total_area))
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

fn worst_aspect_ratio(row_areas: &[f32], short_side: f32) -> f32 {
    if row_areas.is_empty() || short_side <= 0.0 {
        return f32::INFINITY;
    }
    let sum: f32 = row_areas.iter().sum();
    if sum <= 0.0 {
        return f32::INFINITY;
    }
    let side_sq = short_side * short_side;
    let sum_sq = sum * sum;
    let mut worst = 0.0f32;
    for &a in row_areas {
        if a <= 0.0 {
            continue;
        }
        let r = (side_sq * a / sum_sq).max(sum_sq / (side_sq * a));
        worst = worst.max(r);
    }
    worst
}

fn squarify_into(
    items: &[(&ContextPartDto, f32)],
    mut rem: Rect,
    total_used: u64,
    out: &mut Vec<TreemapTile>,
) {
    let mut idx = 0usize;
    while idx < items.len() && rem.w > 0.5 && rem.h > 0.5 {
        let short_side = rem.w.min(rem.h);
        let mut row: Vec<(&ContextPartDto, f32)> = vec![items[idx]];
        let mut row_areas: Vec<f32> = vec![items[idx].1];
        idx += 1;

        while idx < items.len() {
            let cur_worst = worst_aspect_ratio(&row_areas, short_side);
            row_areas.push(items[idx].1);
            let next_worst = worst_aspect_ratio(&row_areas, short_side);
            if next_worst <= cur_worst {
                row.push(items[idx]);
                idx += 1;
            } else {
                row_areas.pop();
                break;
            }
        }

        let row_sum: f32 = row_areas.iter().sum();
        if rem.w >= rem.h {
            let strip_w = (row_sum / rem.h.max(1.0)).min(rem.w);
            let mut y = rem.y;
            for (i, (part, area)) in row.iter().enumerate() {
                let h = if i + 1 == row.len() {
                    (rem.y + rem.h - y).max(0.0)
                } else {
                    (area / strip_w.max(1.0)).min(rem.y + rem.h - y)
                };
                out.push(TreemapTile {
                    kind: part.kind.clone(),
                    tokens: part.tokens,
                    share_pct: (part.tokens as f32 / total_used.max(1) as f32) * 100.0,
                    rect: Rect::new(rem.x, y, strip_w, h),
                    is_free: false,
                });
                y += h;
            }
            rem = Rect::new(rem.x + strip_w, rem.y, (rem.w - strip_w).max(0.0), rem.h);
        } else {
            let strip_h = (row_sum / rem.w.max(1.0)).min(rem.h);
            let mut x = rem.x;
            for (i, (part, area)) in row.iter().enumerate() {
                let w = if i + 1 == row.len() {
                    (rem.x + rem.w - x).max(0.0)
                } else {
                    (area / strip_h.max(1.0)).min(rem.x + rem.w - x)
                };
                out.push(TreemapTile {
                    kind: part.kind.clone(),
                    tokens: part.tokens,
                    share_pct: (part.tokens as f32 / total_used.max(1) as f32) * 100.0,
                    rect: Rect::new(x, rem.y, w, strip_h),
                    is_free: false,
                });
                x += w;
            }
            rem = Rect::new(rem.x, rem.y + strip_h, rem.w, (rem.h - strip_h).max(0.0));
        }
    }
}

/// 按 Hamilton 最大余数法将上下文分区映射到 20×10 = 200 格全宽华夫格（每个元素为分区 `kind` 或 `"free"`），
/// 并保证每个 `tokens > 0` 的活跃分区至少获得 1 格可见色块。
pub(crate) fn compute_waffle_grid(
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
    let raw_occupied = ((total_used as f64 / window as f64) * WAFFLE_CELLS as f64)
        .round()
        .clamp(1.0, WAFFLE_CELLS as f64) as usize;
    let occupied_cells = raw_occupied.max(positive.len()).min(WAFFLE_CELLS);

    let exact_shares: Vec<f64> = positive
        .iter()
        .map(|p| (p.tokens as f64 / sum_parts.max(1) as f64) * occupied_cells as f64)
        .collect();

    let mut quotas: Vec<(&str, usize, f64)> = if exact_shares.iter().all(|&e| e >= 1.0) {
        positive
            .iter()
            .zip(exact_shares)
            .map(|(p, exact)| {
                let floor = exact.floor() as usize;
                (p.kind.as_str(), floor, exact - floor as f64)
            })
            .collect()
    } else {
        // 先为每个活跃分区保底 1 格，再按超出 1 格的剩余权重走 Hamilton 最大余数法分配剩余格数
        let rem_cells = occupied_cells.saturating_sub(positive.len());
        let excess: Vec<f64> = exact_shares.iter().map(|&e| (e - 1.0).max(0.0)).collect();
        let excess_sum: f64 = excess.iter().sum();
        positive
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let add_exact = if rem_cells == 0 {
                    0.0
                } else if excess_sum > 0.0 {
                    (excess[i] / excess_sum) * rem_cells as f64
                } else {
                    (p.tokens as f64 / sum_parts.max(1) as f64) * rem_cells as f64
                };
                let add_floor = add_exact.floor() as usize;
                (p.kind.as_str(), 1 + add_floor, add_exact - add_floor as f64)
            })
            .collect()
    };

    let assigned: usize = quotas.iter().map(|(_, c, _)| *c).sum();
    let mut order: Vec<usize> = (0..quotas.len()).collect();
    order.sort_by(|&a, &b| {
        quotas[b]
            .2
            .partial_cmp(&quotas[a].2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cmp(&b))
    });
    for idx in order
        .into_iter()
        .take(occupied_cells.saturating_sub(assigned))
    {
        quotas[idx].1 += 1;
    }

    let mut cells = Vec::with_capacity(WAFFLE_CELLS);
    for (kind, count, _) in quotas {
        for _ in 0..count {
            if cells.len() < WAFFLE_CELLS {
                cells.push(kind.to_string());
            }
        }
    }
    while cells.len() < WAFFLE_CELLS {
        cells.push("free".to_string());
    }
    cells
}

/// 在矩形内部绘制数学裁剪后的 45° 斜线阴影（用于面积图空闲窗口）。
fn paint_hatched_rect(painter: &mut Painter<'_>, rect: Rect, stroke: Color) {
    let x0 = rect.x + 1.0;
    let y0 = rect.y + 1.0;
    let x1 = rect.x + rect.w - 1.0;
    let y1 = rect.y + rect.h - 1.0;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = x1 - x0;
    let h = y1 - y0;
    let mut d = -h;
    while d < w + h {
        let t_min = (-d).max(0.0);
        let t_max = (w - d).min(h);
        if t_max > t_min {
            let p0 = (x0 + d + t_min, y0 + t_min);
            let p1 = (x0 + d + t_max, y0 + t_max);
            painter.line(p0, p1, 1.0, stroke);
        }
        d += HATCH_STEP_PX;
    }
}

pub(super) fn paint_treemap_canvas(
    painter: &mut Painter<'_>,
    p: &Palette,
    tiles: &[TreemapTile],
    selected_kind: Option<&str>,
    hovered_kind: Option<&str>,
) {
    let dark = p.is_dark();
    let inset = 1.5f32;
    let label_font = Font::ui(11.0);
    let mut bold_font = Font::ui(11.0);
    bold_font.weight = FontWeight(600);

    for tile in tiles {
        let r = Rect::new(
            tile.rect.x + inset,
            tile.rect.y + inset,
            (tile.rect.w - inset * 2.0).max(1.0),
            (tile.rect.h - inset * 2.0).max(1.0),
        );
        let is_selected = selected_kind == Some(tile.kind.as_str());
        let is_hovered = hovered_kind == Some(tile.kind.as_str());
        let dimmed = selected_kind.is_some() && !is_selected && !tile.is_free;

        if tile.is_free {
            let bg = c_alpha(p.surface_container_high, if dark { 0.45 } else { 0.65 });
            painter.rounded(r, 6.0, bg);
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

        let (name_zh, hex) = part_meta(&tile.kind, dark);
        let alpha = if dimmed {
            0.32
        } else if is_hovered || is_selected {
            0.96
        } else {
            0.84
        };
        painter.rounded(r, 6.0, c_alpha(hex, alpha));

        if is_selected || is_hovered {
            let hi = c_alpha(if dark { 0xFFFFFF } else { 0x0F172A }, 0.65);
            painter.line(
                (r.x + 4.0, r.y + 1.0),
                (r.x + r.w - 4.0, r.y + 1.0),
                1.5,
                hi,
            );
        }

        let fg = Color::hex(0xFFFFFF).alpha(if dimmed { 0.65 } else { 0.98 });
        if r.w >= 46.0 && r.h >= 22.0 {
            let show_pct = r.h >= 38.0;
            let title_w = painter.measure(bold_font, name_zh);
            if title_w + 10.0 <= r.w {
                let ty = if show_pct {
                    r.y + 8.0
                } else {
                    r.y + (r.h - 12.0) * 0.5
                };
                painter.text(bold_font, (r.x + 7.0, ty), name_zh, fg);
                if show_pct {
                    let pct_txt = format!("{:.0}%", tile.share_pct);
                    if painter.measure(label_font, &pct_txt) + 10.0 <= r.w {
                        painter.text(label_font, (r.x + 7.0, ty + 14.0), &pct_txt, fg.alpha(0.86));
                    }
                }
            }
        }
    }
}

fn waffle_geometry(rect: Rect) -> (f32, f32, f32, f32, f32) {
    let cols = WAFFLE_COLS as f32;
    let rows = WAFFLE_ROWS as f32;
    let cell_w = (rect.w - WAFFLE_GAP_PX * (cols - 1.0)) / cols;
    let cell_h = (rect.h - WAFFLE_GAP_PX * (rows - 1.0)) / rows;
    let cell = cell_w.min(cell_h).max(2.0);
    let grid_w = cell * cols + WAFFLE_GAP_PX * (cols - 1.0);
    let grid_h = cell * rows + WAFFLE_GAP_PX * (rows - 1.0);
    let ox = rect.x + (rect.w - grid_w).max(0.0) * 0.5;
    let oy = rect.y + (rect.h - grid_h).max(0.0) * 0.5;
    (cell, grid_w, grid_h, ox, oy)
}

pub(super) fn paint_waffle_canvas(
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
        let row = idx / WAFFLE_COLS;
        let col = idx % WAFFLE_COLS;
        let x = ox + col as f32 * (cell + WAFFLE_GAP_PX);
        let y = oy + row as f32 * (cell + WAFFLE_GAP_PX);
        let color = if kind == "free" {
            free_col
        } else {
            let (_, hex) = part_meta(kind, dark);
            let active = selected_kind.is_none() || selected_kind == Some(kind.as_str());
            let boost = hovered_kind == Some(kind.as_str());
            c_alpha(
                hex,
                if boost {
                    1.0
                } else if active {
                    0.90
                } else {
                    0.26
                },
            )
        };
        painter.rounded(Rect::new(x, y, cell, cell), radius, color);
    }
}

pub(super) fn hit_test_waffle(rect: Rect, px: f32, py: f32, cells: &[String]) -> Option<String> {
    let (cell, grid_w, grid_h, ox, oy) = waffle_geometry(rect);
    if px < ox || py < oy || px > ox + grid_w || py > oy + grid_h {
        return None;
    }
    let step = cell + WAFFLE_GAP_PX;
    let col = ((px - ox) / step).floor() as usize;
    let row = ((py - oy) / step).floor() as usize;
    if col >= WAFFLE_COLS || row >= WAFFLE_ROWS {
        return None;
    }
    let kind = cells.get(row * WAFFLE_COLS + col)?;
    (kind != "free").then(|| kind.clone())
}

#[cfg(test)]
mod tests {
    use super::super::context_card::ContextItemDto;
    use super::*;

    fn sample_parts() -> Vec<ContextPartDto> {
        vec![
            ContextPartDto {
                kind: "system".into(),
                tokens: 4_000,
                items: vec![ContextItemDto {
                    name: "prompt".into(),
                    tag: String::new(),
                    n: 0,
                    tokens: 4_000,
                }],
            },
            ContextPartDto {
                kind: "tools".into(),
                tokens: 12_000,
                items: vec![ContextItemDto {
                    name: "github".into(),
                    tag: "mcp".into(),
                    n: 8,
                    tokens: 12_000,
                }],
            },
            ContextPartDto {
                kind: "files".into(),
                tokens: 24_000,
                items: vec![ContextItemDto {
                    name: "src/lib.rs".into(),
                    tag: "read".into(),
                    n: 0,
                    tokens: 24_000,
                }],
            },
            ContextPartDto {
                kind: "chat".into(),
                tokens: 60_000,
                items: vec![ContextItemDto {
                    name: "1".into(),
                    tag: "turn".into(),
                    n: 0,
                    tokens: 60_000,
                }],
            },
        ]
    }

    #[test]
    fn squarified_treemap_preserves_bounds_and_includes_free_space() {
        let bounds = Rect::new(0.0, 0.0, 480.0, 156.0);
        let tiles = layout_squarified_treemap(bounds, &sample_parts(), 100_000, Some(200_000));
        assert_eq!(tiles.len(), 5);
        assert!(tiles.iter().any(|t| t.is_free && t.tokens == 100_000));
        for tile in &tiles {
            assert!(tile.rect.w > 0.0 && tile.rect.h > 0.0);
            assert!(tile.rect.x >= bounds.x - 0.1);
            assert!(tile.rect.y >= bounds.y - 0.1);
            assert!(tile.rect.x + tile.rect.w <= bounds.x + bounds.w + 0.2);
            assert!(tile.rect.y + tile.rect.h <= bounds.y + bounds.h + 0.2);
        }
        let sys = tiles.iter().find(|t| t.kind == "system").expect("system");
        assert!(sys.rect.w * sys.rect.h > 1_200.0);
    }

    #[test]
    fn waffle_grid_always_produces_200_cells_and_guarantees_every_positive_part_visible() {
        let cells = compute_waffle_grid(&sample_parts(), 100_000, Some(200_000));
        assert_eq!(cells.len(), WAFFLE_CELLS);
        assert_eq!(WAFFLE_CELLS, 200);
        let free_count = cells.iter().filter(|c| c.as_str() == "free").count();
        assert_eq!(free_count, 100);
        assert!(cells.iter().any(|c| c == "system"));
        assert!(cells.iter().any(|c| c == "tools"));
        assert!(cells.iter().any(|c| c == "files"));
        assert!(cells.iter().any(|c| c == "chat"));

        // Tiny usage against a 1M context window still gives every non-zero category >= 1 cell.
        let tiny_parts = vec![
            ContextPartDto {
                kind: "system".into(),
                tokens: 80,
                items: Vec::new(),
            },
            ContextPartDto {
                kind: "tools".into(),
                tokens: 120,
                items: Vec::new(),
            },
            ContextPartDto {
                kind: "memory".into(),
                tokens: 40,
                items: Vec::new(),
            },
            ContextPartDto {
                kind: "chat".into(),
                tokens: 1_200,
                items: Vec::new(),
            },
        ];
        let tiny_cells = compute_waffle_grid(&tiny_parts, 1_440, Some(1_000_000));
        assert_eq!(tiny_cells.len(), 200);
        for expected in ["system", "tools", "memory", "chat"] {
            assert!(
                tiny_cells.iter().any(|c| c == expected),
                "expected active category {expected} to get at least 1 visible waffle cell"
            );
        }

        // Full-width geometry fills horizontal card width (~21px cells inside 500x248 canvas).
        let canvas = Rect::new(10.0, 20.0, 500.0, 248.0);
        let (cell, grid_w, _, ox, oy) = waffle_geometry(canvas);
        assert!(cell >= 20.0, "expected large readable cells, got {cell}");
        assert!(
            grid_w >= 460.0,
            "expected full-width grid without blank side margins, got {grid_w}"
        );
        assert_eq!(
            hit_test_waffle(canvas, ox + 4.0, oy + 4.0, &tiny_cells).as_deref(),
            Some("system")
        );
    }

    #[test]
    fn context_health_matches_four_tier_thresholds() {
        assert_eq!(context_health(40_000, 100_000).0, Status::Ok);
        assert_eq!(context_health(60_000, 100_000).0, Status::Idle);
        assert_eq!(context_health(80_000, 100_000).0, Status::Warn);
        assert_eq!(context_health(95_000, 100_000).0, Status::Error);
    }
}
