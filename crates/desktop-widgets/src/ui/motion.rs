pub use super::components::state_layer_hover;
use super::components::{c, label, tonal_section};
use crate::tokens::{Palette, grid_columns, size, type_scale};
use crate::ui::components::ContainerDynExt;
use cpui::{Color, Motion, Ui};
use std::hash::Hash;

#[inline]
pub fn motion_for(reduce_motion: bool, seconds: f32) -> Motion {
    if reduce_motion {
        Motion::new(0.0)
    } else {
        Motion::new(seconds).cubic_bezier(0.2, 0.0, 0.0, 1.0)
    }
}

pub fn entrance(ui: &mut Ui<'_>, key: impl Hash, reduce_motion: bool, seconds: f32) -> f32 {
    if reduce_motion {
        return 1.0;
    }
    let first = ui.local_mut(
        ("entrance-local", &key),
        || true,
        |pending| std::mem::replace(pending, false),
    );
    let shown = ui.animate_with(
        ("entrance", &key),
        if first { 0.0 } else { 1.0 },
        motion_for(reduce_motion, seconds),
    );
    if first {
        ui.request_repaint();
    }
    shown
}

pub fn slide_over_progress(
    ui: &mut Ui<'_>,
    key: impl Hash,
    open: bool,
    reduce_motion: bool,
) -> f32 {
    ui.animate_with(
        key,
        if open { 1.0 } else { 0.0 },
        motion_for(reduce_motion, 0.18),
    )
}

#[inline]
pub fn modal_scrim(p: &Palette, shown: f32) -> Color {
    Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 } * shown)
}

#[inline]
pub fn overlay_shadow(p: &Palette) -> (f32, f32, Color) {
    let s = p.shadow_overlay_spec();
    (s.blur, s.offset_y, Color::hex(0x000000).alpha(s.alpha))
}

#[inline]
pub fn card_hover_shadow(p: &Palette) -> (f32, f32, Color) {
    let s = p.shadow_card_hover_spec();
    (s.blur, s.offset_y, Color::hex(0x000000).alpha(s.alpha))
}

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
    ui.row().items_center().gap(8.0).show(|ui| {
        ui.spinner().size(14.0);
        label(ui, type_scale::SUB, p.text_secondary, text);
    });
}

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
        .show(|ui| {
            for _ in 0..n {
                tonal_section(ui, p)
                    .w_fill()
                    .p(16.0)
                    .gap(10.0)
                    .border(1.0, c(p.hairline))
                    .show(|ui| {
                        ui.skeleton().w(120.0).h(16.0).rounded(5.0);
                        ui.skeleton().w_fill().h(12.0).rounded(4.0);
                        ui.skeleton().w(180.0).h(12.0).rounded(4.0);
                    });
            }
        });
}
