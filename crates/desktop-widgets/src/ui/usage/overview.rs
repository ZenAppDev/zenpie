use cpui::Ui;
use crate::pages::Status;
use crate::shell::PageId;
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{
    c, dot, label,
    tonal_section,
};

pub const KPI_METRIC_SCALE: (f32, u16, f32) = (18.0, 600, 24.0);

std::thread_local! {
    pub static TEST_USAGE_SECTIONS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub static TEST_USAGE_BOUNDS: std::cell::RefCell<std::collections::BTreeMap<String, cpui::Rect>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[cfg(test)]
pub fn record_test_bound(key: impl Into<String>, rect: cpui::Rect) {
    TEST_USAGE_BOUNDS.with(|slot| {
        slot.borrow_mut().insert(key.into(), rect);
    });
}

#[cfg(not(test))]
pub fn record_test_bound(_key: impl Into<String>, _rect: cpui::Rect) {}


pub fn usage_content_avail_w(viewport_w: f32, sidebar_pref_collapsed: bool) -> f32 {
    let sidebar_w = if sidebar_pref_collapsed || sidebar_collapsed(viewport_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1 - 24.0)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(320.0)
}


pub fn compute_usage_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let mut cols = grid_columns(viewport_w);
    let content_avail = usage_content_avail_w(viewport_w, sidebar_pref_collapsed);
    let calc_card_w = |n: usize| -> f32 {
        ((content_avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor()
    };
    while cols > 1 && calc_card_w(cols) < size::MIN_CARD_W {
        cols -= 1;
    }
    cols.max(1) as u32
}



pub fn compute_kpi_grid_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let content_avail = usage_content_avail_w(viewport_w, sidebar_pref_collapsed);
    if content_avail >= 860.0 { 4 } else { 2 }
}

pub enum QuotaSetupAction {
    OpenPoolDialog {
        title: String,
        plugin_id: String,
        pool: String,
    },
    GotoProvider(String),
}

pub enum QuotaDisplayAction {
    Move {
        all_keys: Vec<String>,
        key: String,
        delta: isize,
    },
    ToggleHide {
        plugin_id: String,
        provider_id: String,
    },
    Reset,
}

#[derive(Default)]
pub struct UsageOverviewActions {
    pub nav_target: Option<PageId>,
    pub open_usage_marketplace: bool,
    pub refresh_quotas: bool,
    pub quota_setup_action: Option<QuotaSetupAction>,
    pub quota_display_action: Option<QuotaDisplayAction>,
    pub set_manage_quota_mode: Option<bool>,
    pub flush_observer_id: Option<String>,
    pub inspect_observer_id: Option<String>,
    pub toggle_observer: Option<(usize, bool)>,
}

pub fn kpi_metric_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl std::fmt::Display,
) -> cpui::Element<'u, 'a, cpui::Text> {
    label(ui, KPI_METRIC_SCALE, color, text).tabular_nums(true)
}


pub struct KpiNotePart {
    pub text: String,
    pub color: Option<u32>,
}

impl KpiNotePart {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            color: None,
        }
    }

    pub fn colored(text: impl Into<String>, color: u32) -> Self {
        Self {
            text: text.into(),
            color: Some(color),
        }
    }
}

pub fn render_kpi_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    title: &str,
    note_parts: &[KpiNotePart],
    status: Status,
    metric: impl FnOnce(&mut Ui<'_>),
) {
    let (_, card_resp) = ui.key(("usage-kpi-card", idx), |ui| {
        tonal_section(ui, p)
            .w_fill()
            .min_w(0.0)
            .px(16.0)
            .py(13.0)
            .gap(6.0)
            .border(1.0, c(p.hairline))
            .justify_between()
            .children_with_response(|ui| {
                ui.column().w_fill().min_w(0.0).gap(5.0).children(|ui| {
                    ui.row().w_fill().min_h(18.0).items_center().children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, title);
                    });
                    ui.flow()
                        .w_fill()
                        .min_h(24.0)
                        .items_center()
                        .gap(5.0)
                        .children(metric);
                });
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .min_h(18.0)
                    .items_start()
                    .gap(6.0)
                    .children(|ui| {
                        
                        
                        ui.row()
                            .h(type_scale::CAPTION.2)
                            .items_center()
                            .children(|ui| {
                                dot(ui, p, status);
                            });
                        ui.flow()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap_x(10.0)
                            .gap_y(2.0)
                            .children(|ui| {
                                for (part_idx, part) in note_parts.iter().enumerate() {
                                    let (_, part_resp) =
                                        ui.row().items_center().children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                part.color.unwrap_or(p.text_secondary),
                                                &part.text,
                                            )
                                            .tabular_nums(true)
                                            .truncate();
                                        });
                                    record_test_bound(
                                        format!("kpi-note-{idx}-{part_idx}"),
                                        part_resp.rect(),
                                    );
                                }
                            });
                    });
            })
    });
    record_test_bound(format!("kpi-card-{idx}"), card_resp.rect());
}

pub mod quota_cards;
