use crate::tokens::Palette;
use crate::tokens::size;
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{c, pointer_on_hover, state_layer_hover};
use cpui::Ui;
use cpui_icons::IconName;
use std::time::Duration;

pub const COPIED_BADGE_DURATION: Duration = Duration::from_millis(1500);

pub fn route_copy_icon_button(
    ui: &mut Ui<'_>,
    p: &Palette,
    name: &str,
    selected: bool,
    copied: bool,
) -> bool {
    let hover_bg = state_layer_hover(p, selected);
    let icon_color = if copied {
        p.ok
    } else if selected {
        p.on_primary_container
    } else {
        p.text_secondary
    };
    let tip = if copied {
        format!("已复制 {name}")
    } else {
        format!("复制 {name}")
    };
    let (_, resp) = ui
        .row()
        .size(22.0, 22.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .hover(|s| s.bg(hover_bg))
        .center()
        .show_with_response(|ui| {
            ui.icon(if copied {
                IconName::Check
            } else {
                IconName::Copy
            })
            .size(12.5)
            .text_color(c(icon_color));
        });
    ui.tooltip(&resp, &tip);
    pointer_on_hover(ui, &resp);
    resp.clicked()
}
