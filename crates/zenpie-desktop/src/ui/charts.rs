use crate::ui::components::{ContainerDynExt, c, c_alpha, label, weight};
use cpui::{CursorIcon, Font, FontWeight, Painter, Rect, Sizing, Ui};
use desktop_model::tokens::{Palette, type_scale};

pub fn chart_series_color(p: &Palette, index: usize) -> u32 {
    let colors: [u32; 8] = if p.is_dark() {
        [
            p.accent_text,
            0x2DD4BF,
            0xFDD663,
            0xC4B5FD,
            0x81C995,
            0xF28B82,
            0x7DD3FC,
            0x94A3B8,
        ]
    } else {
        [
            p.accent, 0x00897B, 0xD97706, 0x7C3AED, 0x188038, 0xD93025, 0x0284C7, 0x5F6368,
        ]
    };
    colors[index % colors.len()]
}

#[derive(Debug, Clone)]
pub struct TimeSeriesBar {
    pub label: String,
    pub value: f64,
    pub secondary_value: f64,
    pub formatted_value: String,
    pub detail: String,
}

fn bar_geom(w: f32, h: f32, count: usize) -> (f32, f32, f32, f32, f32, f32, f32) {
    let (pad_x, plot_y) = (6.0f32, 8.0f32);
    let plot_w = (w - pad_x * 2.0).max(1.0);
    let plot_h = (h - plot_y - 22.0).max(12.0);
    let slot_w = plot_w / count.max(1) as f32;
    let bar_w = (slot_w * 0.62).clamp(3.0, 28.0);
    (
        pad_x,
        plot_y,
        plot_w,
        plot_h,
        slot_w,
        bar_w,
        (slot_w - bar_w) * 0.5,
    )
}

fn paint_bars(
    painter: &mut Painter<'_>,
    p: &Palette,
    bars: &[TimeSeriesBar],
    bar_color: u32,
    secondary_color: Option<u32>,
    hovered: Option<usize>,
) {
    let (w, h) = painter.size();
    if w < 16.0 || h < 32.0 || bars.is_empty() {
        return;
    }
    let (plot_x, plot_y, plot_w, plot_h, slot_w, bar_w, bar_inset) = bar_geom(w, h, bars.len());
    let max_val = bars
        .iter()
        .map(|b| b.value.max(0.0) + b.secondary_value.max(0.0))
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let grid_col = c_alpha(p.hairline, if p.is_dark() { 0.72 } else { 0.90 });
    for step in [0.0f32, 0.5, 1.0] {
        let y = plot_y + plot_h * step;
        painter.line((plot_x, y), (plot_x + plot_w, y), 1.0, grid_col);
    }

    let hover_band = c_alpha(p.primary_container, if p.is_dark() { 0.24 } else { 0.36 });
    let radius = (bar_w * 0.25).clamp(2.0, 5.0);
    let bottom_y = plot_y + plot_h;
    for (idx, bar) in bars.iter().enumerate() {
        let slot_x = plot_x + idx as f32 * slot_w;
        if hovered == Some(idx) {
            painter.rounded(
                Rect::new(slot_x + 1.0, plot_y, (slot_w - 2.0).max(2.0), plot_h),
                4.0,
                hover_band,
            );
        }
        let primary_v = bar.value.max(0.0);
        let secondary_v = bar.secondary_value.max(0.0);
        let total_v = primary_v + secondary_v;
        if total_v <= 0.0 {
            continue;
        }
        let alpha = match hovered {
            Some(h_idx) if h_idx == idx => 1.0,
            Some(_) => 0.42,
            None => 0.86,
        };
        let total_h = ((total_v / max_val) as f32 * plot_h).clamp(3.0, plot_h);
        let x = slot_x + bar_inset;
        let top_y = bottom_y - total_h;
        if let Some(sec_col) = secondary_color
            && secondary_v > 0.0
        {
            let primary_h = ((primary_v / total_v) as f32 * total_h).clamp(0.0, total_h);
            let sec_h = (total_h - primary_h).max(0.0);
            if sec_h > 0.5 {
                painter.rounded(
                    Rect::new(x, top_y, bar_w, sec_h + radius.min(primary_h)),
                    radius,
                    c_alpha(sec_col, alpha),
                );
            }
            if primary_h > 0.5 {
                painter.rounded(
                    Rect::new(x, bottom_y - primary_h, bar_w, primary_h),
                    radius.min(primary_h * 0.5),
                    c_alpha(bar_color, alpha),
                );
            }
        } else {
            painter.rounded(
                Rect::new(x, top_y, bar_w, total_h),
                radius,
                c_alpha(bar_color, alpha),
            );
        }
    }

    let tick_font = Font::ui(10.5);
    let mut active_font = tick_font;
    active_font.weight = FontWeight(600);
    let label_y = bottom_y + 6.0;
    let stride = bars
        .len()
        .div_ceil(((plot_w / 62.0).floor() as usize).clamp(2, 8))
        .max(1);
    let mut last_right = -100.0f32;
    for (idx, bar) in bars.iter().enumerate() {
        let is_hovered = hovered == Some(idx);
        if idx != 0 && idx + 1 != bars.len() && !is_hovered && idx % stride != 0 {
            continue;
        }
        let font = if is_hovered { active_font } else { tick_font };
        let tw = painter.measure(font, &bar.label);
        let tx = (plot_x + (idx as f32 + 0.5) * slot_w - tw * 0.5)
            .clamp(plot_x, (plot_x + plot_w - tw).max(plot_x));
        if !is_hovered && tx < last_right + 8.0 {
            continue;
        }
        painter.text(
            font,
            (tx, label_y),
            &bar.label,
            c(if is_hovered {
                p.text_primary
            } else {
                p.text_tertiary
            }),
        );
        last_right = tx + tw;
    }
}

#[inline(never)]
pub fn render_time_series_bar_chart(
    ui: &mut Ui<'_>,
    p: &Palette,
    id: &str,
    bars: &[TimeSeriesBar],
    height: f32,
    bar_color: u32,
    secondary_color: Option<u32>,
) {
    if bars.is_empty() {
        ui.column()
            .w_fill()
            .h(height.max(80.0))
            .center()
            .show(|ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "暂无时间序列数据");
            });
        return;
    }
    let prev_hovered = ui.local_mut(("ts-chart-hover", id), || None::<usize>, |slot| *slot);
    let clamped = prev_hovered.filter(|&i| i < bars.len());
    let mut rect = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut hovered = false;

    ui.column().w_fill().gap(6.0).show(|ui| {
        ui.row()
            .w_fill()
            .min_h(18.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                if let Some(bar) = clamped.and_then(|i| bars.get(i)) {
                    ui.row().items_center().gap(8.0).show(|ui| {
                        ui.row().size(7.0, 7.0).rounded_full().bg(c(bar_color));
                        label(ui, type_scale::CAPTION, p.text_primary, &bar.label)
                            .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_primary,
                            &bar.formatted_value,
                        )
                        .font_weight(weight(600))
                        .tabular_nums(true);
                        if !bar.detail.is_empty() {
                            label(ui, type_scale::CAPTION, p.text_secondary, &bar.detail)
                                .tabular_nums(true)
                                .truncate();
                        }
                    });
                } else if let Some(top) = bars.iter().max_by(|a, b| {
                    (a.value + a.secondary_value).total_cmp(&(b.value + b.secondary_value))
                }) {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("峰值 {} · {}", top.formatted_value, top.label),
                    )
                    .tabular_nums(true);
                }
            });
        ui.column().w_fill().h(height.max(96.0)).show(|ui| {
            let resp = ui
                .canvas(Sizing::FILL, Sizing::FILL)
                .aria_label("用量趋势柱状图")
                .paint(|painter| {
                    paint_bars(painter, p, bars, bar_color, secondary_color, clamped);
                });
            rect = resp.rect();
            hovered = resp.hovered();
        });
    });

    let next_hover = if hovered
        && rect.w > 8.0
        && let Some((px, _)) = ui.pointer()
    {
        let (plot_x, _, plot_w, _, slot_w, _, _) = bar_geom(rect.w, rect.h, bars.len());
        let rel_x = px - rect.x - plot_x;
        (0.0..=plot_w)
            .contains(&rel_x)
            .then(|| ((rel_x / slot_w).floor() as usize).min(bars.len() - 1))
    } else {
        None
    };
    if next_hover.is_some() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if next_hover != prev_hovered {
        ui.local_mut(
            ("ts-chart-hover", id),
            || None::<usize>,
            |slot| *slot = next_hover,
        );
        ui.request_repaint();
    }
}
