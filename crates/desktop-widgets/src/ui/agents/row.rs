use crate::tokens::Palette;
use crate::ui::components::filter_chip;
use cpui::Ui;

pub fn inline_choice_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    selected: bool,
    _tabular: bool,
) -> bool {
    filter_chip(ui, p, text, selected).clicked()
}
