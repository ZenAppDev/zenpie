use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{c, c_alpha, label, pointer_on_hover, state_layer_hover, weight};
use cpui::Ui;

pub fn inline_choice_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    selected: bool,
    tabular: bool,
) -> bool {
    let hover = state_layer_hover(p, selected);
    let (_, resp) = ui
        .row()
        .min_h(30.0)
        .px(11.0)
        .py(4.0)
        .rounded_full()
        .bg(c(if selected {
            p.primary_container()
        } else {
            p.surface_container_high()
        }))
        .border(
            1.0,
            if selected {
                c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.35 })
            } else {
                c_alpha(p.hairline, 0.7)
            },
        )
        .hover(|s| s.bg(hover))
        .items_center()
        .show_with_response(|ui| {
            let txt = label(
                ui,
                type_scale::SUB,
                if selected {
                    p.accent_text()
                } else {
                    p.text_primary
                },
                text,
            )
            .font_weight(weight(if selected { 600 } else { 500 }));
            if tabular {
                let _ = txt.tabular_nums(true);
            }
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}
