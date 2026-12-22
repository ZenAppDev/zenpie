use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{c, label, pointer_on_hover, state_layer_hover, weight};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::FieldSpec;

pub fn field_display_label(field: &FieldSpec) -> &str {
    let trimmed = field.label.trim();
    if trimmed.is_empty() {
        field.key.as_str()
    } else {
        trimmed
    }
}

pub fn field_required_label(field: &FieldSpec) -> String {
    let base = field_display_label(field);
    if field.required {
        format!("{base} *")
    } else {
        base.to_string()
    }
}

pub fn field_placeholder(field: &FieldSpec) -> &str {
    field.placeholder.as_deref().unwrap_or("")
}

pub fn field_description(field: &FieldSpec) -> Option<&str> {
    field
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn format_range_hint<T: std::fmt::Display>(min: Option<&T>, max: Option<&T>) -> Option<String> {
    match (min, max) {
        (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
        (Some(lo), None) => Some(format!("最小 {lo}")),
        (None, Some(hi)) => Some(format!("最大 {hi}")),
        (None, None) => None,
    }
}

pub fn render_decl_field_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    title_scale: (f32, u16, f32),
    desc_scale: (f32, u16, f32),
    label_display: &str,
    desc: Option<&str>,
) {
    ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
        label(ui, title_scale, p.text_primary, label_display)
            .font_weight(weight(500))
            .w_fill();
        if let Some(d) = desc {
            label(ui, desc_scale, p.text_secondary, d).w_fill();
        }
    });
}

pub fn render_advanced_toggle(ui: &mut Ui<'_>, p: &Palette, expanded: &mut bool, count: usize) {
    let (_, adv_resp) = ui.row().items_center().gap(6.0).show_with_response(|ui| {
        ui.icon(if *expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(13.0)
        .text_color(c(p.text_secondary));
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            format!("更多选项（{count}）"),
        );
    });
    pointer_on_hover(ui, &adv_resp);
    if adv_resp.clicked() {
        *expanded = !*expanded;
    }
}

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
            .show_with_response(|ui| {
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
