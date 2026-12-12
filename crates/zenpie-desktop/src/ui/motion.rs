//! CPUI motion primitives: cubic ease-out curve, `reduce_motion`-aware [`cpui::Motion`],
//! mount-gated skeleton / loading shimmer (`0.0%` idle CPU when settled), and overlay shadow specs.

use cpui::{Color, Motion, Ui};

use crate::tokens::{Palette, grid_columns, size, type_scale};

pub use super::components::state_layer_hover;
use super::components::{c, label, tonal_section};

/// Brisk cubic deceleration curve (strictly monotonic ease-out, zero overshoot).
#[inline]
pub fn m3_ease_out(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Build a CPUI [`Motion`] curve honoring `reduce_motion` (`0.0s` instant snap when reduced).
#[inline]
pub fn motion_for(reduce_motion: bool, seconds: f32) -> Motion {
    if reduce_motion {
        Motion::new(0.0)
    } else {
        Motion::new(seconds).cubic_bezier(0.2, 0.0, 0.0, 1.0)
    }
}

/// Primary elevated overlay shadow `(blur, offset_y, color)` matching [`Palette::shadow_overlay_spec`].
#[inline]
pub fn overlay_shadow(p: &Palette) -> (f32, f32, Color) {
    let s = p.shadow_overlay_spec();
    (s.blur, s.offset_y, Color::hex(0x000000).alpha(s.alpha))
}

/// Subtle card hover shadow `(blur, offset_y, color)` matching [`Palette::shadow_card_hover_spec`].
#[inline]
pub fn card_hover_shadow(p: &Palette) -> (f32, f32, Color) {
    let s = p.shadow_card_hover_spec();
    (s.blur, s.offset_y, Color::hex(0x000000).alpha(s.alpha))
}

/// Strictly mount-gated loading indicator: mounts ONLY while `is_loading && is_empty`
/// so settled/populated views consume `0.0%` CPU.
pub fn mount_gated_shimmer(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    is_loading: bool,
    is_empty: bool,
) {
    if !(is_loading && is_empty) {
        return;
    }
    ui.row().items_center().gap(8.0).children(|ui| {
        ui.spinner().size(14.0);
        label(ui, type_scale::SUB, p.text_secondary, text);
    });
}

/// Strictly mount-gated skeleton card grid: mounts ONLY while `is_loading && is_empty`
/// and unmounts immediately once items or an error arrive (`0.0%` idle CPU).
pub fn mount_gated_skeleton_cards(
    ui: &mut Ui<'_>,
    p: &Palette,
    count: usize,
    card_width: f32,
    is_loading: bool,
    is_empty: bool,
) {
    if !(is_loading && is_empty) {
        return;
    }
    let n = count.clamp(1, 12);
    let (vp_w, _) = ui.window_size();
    let cols = if card_width > 0.0 {
        let approx_avail = (vp_w - size::SIDEBAR_W - 2.0 * size::CONTENT_PAD.1).max(card_width);
        let raw = ((approx_avail + size::GRID_GAP) / (card_width + size::GRID_GAP)).floor() as u32;
        raw.clamp(1, 3)
    } else {
        grid_columns(vp_w).clamp(1, 3) as u32
    };
    ui.grid_cols(cols)
        .w_fill()
        .gap(size::GRID_GAP)
        .items_stretch()
        .children(|ui| {
            for _ in 0..n {
                tonal_section(ui, p)
                    .w_fill()
                    .p(16.0)
                    .gap(10.0)
                    .border(1.0, c(p.hairline))
                    .children(|ui| {
                        ui.skeleton().w(120.0).h(16.0).rounded(5.0);
                        ui.skeleton().w_fill().h(12.0).rounded(4.0);
                        ui.skeleton().w(180.0).h(12.0).rounded(4.0);
                    });
            }
        });
}
