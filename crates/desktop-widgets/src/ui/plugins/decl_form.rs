use cpui::Ui;
use cpui_icons::IconName;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, label, pointer_on_hover, state_layer_hover, weight,
};

pub struct DeclChipStyle {
    pub height: f32,
    pub px: f32,
    pub inactive_bg: u32,
    pub show_check: bool,
}

pub fn decl_option_chip(
    ui: &mut Ui<'_>,
    p: &Palette,
    key: String,
    opt_label: &str,
    active: bool,
    style: DeclChipStyle,
) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui.key(key, |ui| {
        ui.row()
            .min_h(style.height)
            .px(style.px)
            .py(4.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(if active {
                p.primary_container
            } else {
                style.inactive_bg
            }))
            .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
            .items_center()
            .when(style.show_check, |r| r.gap(5.0))
            .children_with_response(|ui| {
                if style.show_check && active {
                    ui.icon(IconName::Check)
                        .size(12.0)
                        .text_color(c(p.on_primary_container));
                }
                label(
                    ui,
                    type_scale::SUB,
                    if active {
                        p.on_primary_container
                    } else {
                        p.text_primary
                    },
                    opt_label,
                )
                .font_weight(weight(if active { 600 } else { 400 }));
            })
    });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}
