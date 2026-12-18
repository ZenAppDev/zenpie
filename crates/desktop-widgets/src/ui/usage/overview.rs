use super::{UsageTelemetrySummary, format_duration_ms, format_token_count};
use crate::pages::Status;
use crate::shell::PageId;
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{c, dot, hairline_h, label, tonal_section};
use cpui::{Rect, Sizing, Ui};

pub const KPI_METRIC_SCALE: (f32, u16, f32) = (18.0, 600, 24.0);

std::thread_local! {
    pub static TEST_USAGE_SECTIONS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub static TEST_USAGE_BOUNDS: std::cell::RefCell<std::collections::BTreeMap<String, cpui::Rect>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[cfg(any(test, feature = "test-probes"))]
pub fn record_test_bound(key: impl Into<String>, rect: cpui::Rect) {
    TEST_USAGE_BOUNDS.with(|slot| {
        slot.borrow_mut().insert(key.into(), rect);
    });
}

#[cfg(not(any(test, feature = "test-probes")))]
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
                ui.row()
                    .w_fill()
                    .h(3.0)
                    .rounded_full()
                    .bg(c(crate::ui::components::status_color(p, status)))
                    .when(status == Status::Idle, |r| r.opacity(0.28));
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

pub struct TokenComposition {
    pub plain_input: u64,
    pub cache_read: u64,
    pub reasoning: u64,
    pub plain_output: u64,
}

impl TokenComposition {
    pub fn from_summary(tel: &UsageTelemetrySummary) -> Self {
        let cache_read = tel.cache_read_tokens.min(tel.input_tokens);
        let reasoning = tel.reasoning_tokens.min(tel.output_tokens);
        Self {
            plain_input: tel.input_tokens.saturating_sub(cache_read),
            cache_read,
            reasoning,
            plain_output: tel.output_tokens.saturating_sub(reasoning),
        }
    }

    pub fn total(&self) -> u64 {
        self.plain_input
            .saturating_add(self.cache_read)
            .saturating_add(self.reasoning)
            .saturating_add(self.plain_output)
    }
}

pub fn render_usage_composition_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    tel: &UsageTelemetrySummary,
    avg_thinking_ms: Option<u64>,
) {
    let comp = TokenComposition::from_summary(tel);
    let total = comp.total();
    let segments: [(u32, &str, u64); 4] = [
        (p.info, "非缓存输入", comp.plain_input),
        (p.ok, "缓存读取", comp.cache_read),
        (p.accent_text(), "思考", comp.reasoning),
        (p.warn, "输出", comp.plain_output),
    ];
    let share = |v: u64| -> f32 {
        if total == 0 {
            0.0
        } else {
            (v as f64 / total as f64 * 100.0) as f32
        }
    };
    tonal_section(ui, p)
        .w_fill()
        .p(16.0)
        .gap(12.0)
        .border(1.0, c(p.hairline))
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "Token 组成与思考");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!("累计 {} Token", format_token_count(total)),
                    )
                    .tabular_nums(true);
                });

            if !tel.has_token_data || total == 0 {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "等待模型调用上报用量后，这里会按输入、缓存、思考与输出拆分 Token 组成。",
                )
                .w_fill();
                return;
            }

            let track = c(p.surface_container_high());
            let bars: Vec<(u32, f32)> = segments
                .iter()
                .map(|(col, _, v)| (*col, share(*v) / 100.0))
                .collect();
            ui.canvas(Sizing::FILL, 10.0).paint(move |painter| {
                let (w, h) = painter.size();
                let radius = h * 0.5;
                painter.rounded(Rect::new(0.0, 0.0, w, h), radius, track);
                let mut x = 0.0_f32;
                for (col, frac) in &bars {
                    let seg_w = (w * frac).clamp(0.0, (w - x).max(0.0));
                    if seg_w > 0.5 {
                        painter.rounded(
                            Rect::new(x, 0.0, seg_w.max(h.min(seg_w)), h),
                            radius,
                            c(*col),
                        );
                        x += seg_w;
                    }
                }
            });

            ui.flow()
                .w_fill()
                .items_center()
                .gap_x(20.0)
                .gap_y(6.0)
                .children(|ui| {
                    for (color, name, value) in segments {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            ui.row().size(7.0, 7.0).rounded_full().bg(c(color));
                            label(ui, type_scale::CAPTION, p.text_secondary, name);
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_primary,
                                format_token_count(value),
                            )
                            .mono()
                            .tabular_nums(true);
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary(),
                                format!("{:.1}%", share(value)),
                            )
                            .mono()
                            .tabular_nums(true);
                        });
                    }
                });

            hairline_h(ui, p);

            let tiles: [(&str, String, u32); 4] = [
                (
                    "平均思考耗时",
                    avg_thinking_ms
                        .map(format_duration_ms)
                        .unwrap_or_else(|| "—".into()),
                    p.accent_text(),
                ),
                (
                    "平均首字延迟",
                    tel.avg_ttft_ms
                        .map(format_duration_ms)
                        .unwrap_or_else(|| "—".into()),
                    p.text_primary,
                ),
                (
                    "平均总耗时",
                    tel.avg_latency_ms
                        .map(format_duration_ms)
                        .unwrap_or_else(|| "—".into()),
                    p.text_primary,
                ),
                (
                    "输出速度",
                    tel.output_tokens_per_sec
                        .map(|v| format!("{v:.1} tok/s"))
                        .unwrap_or_else(|| "—".into()),
                    p.text_primary,
                ),
            ];
            ui.row()
                .w_fill()
                .flex_wrap()
                .gap_x(28.0)
                .gap_y(10.0)
                .children(|ui| {
                    for (name, value, color) in tiles {
                        ui.column().min_w(104.0).gap(2.0).children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_tertiary(), name);
                            label(ui, type_scale::GROUP, color, value)
                                .mono()
                                .tabular_nums(true);
                        });
                    }
                });
        });
}
