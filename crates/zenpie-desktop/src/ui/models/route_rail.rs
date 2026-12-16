//! `260px` Left Master Rail for Tab 1 (`路由线路`) inside `PageId::Routing` (`路由与转发`):
//! - Live search input (`搜索线路或模型…`) + primary `+ 新建` button
//! - Custom backup routes with default badge, node count, strategy label, and alias count
//! - Optional standalone alias table entry (when unassociated aliases exist)
//! - Folded auto-synced provider models (auto-expanded when searching)
//! - Footer showing the active default fallback route with quick clear button.

use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::RouterRouteDto;

use super::route_detail::short_strategy_label;
use super::route_editor::{
    ROUTE_RAIL_W, ResolvedRouteSelection, RouteEditorSnapshot, RouteEditorState,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, hairline_v, info_pill, label, mono_text, pointer_on_hover, scroll_column,
    state_layer_hover, subtle_pill, weight,
};

const AUTO_ROUTE_LIMIT: usize = 24;
const COPIED_BADGE_DURATION: Duration = Duration::from_millis(1500);

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_ROUTE_COPY_BUTTONS: std::cell::RefCell<Vec<(String, cpui::Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    pub(super) static LAST_CUSTOM_ROUTE_ROWS: std::cell::RefCell<Vec<(String, cpui::Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn route_copy_icon_button(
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
        .children_with_response(|ui| {
            ui.icon(if copied {
                IconName::Check
            } else {
                IconName::Copy
            })
            .size(12.5)
            .text_color(c(icon_color));
        });
    #[cfg(test)]
    LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow_mut().push((name.to_string(), resp.rect())));
    ui.tooltip(&resp, &tip);
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

pub(super) struct RouteRailOutcome {
    pub(super) clicked_selection: Option<String>,
    pub(super) clicked_new: bool,
    pub(super) clear_default: bool,
    pub(super) copied_route: Option<String>,
}

pub(super) struct RouteRailParams<'a> {
    pub(super) snap: &'a RouteEditorSnapshot,
    pub(super) custom_routes: &'a [&'a RouterRouteDto],
    pub(super) auto_routes: &'a [&'a RouterRouteDto],
    pub(super) standalone_alias_count: usize,
    pub(super) resolved: &'a ResolvedRouteSelection,
    pub(super) read_only: bool,
}

impl RouteEditorState {
    pub(super) fn render_left_rail(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        params: RouteRailParams<'_>,
    ) -> RouteRailOutcome {
        let RouteRailParams {
            snap,
            custom_routes,
            auto_routes,
            standalone_alias_count,
            resolved,
            read_only,
        } = params;
        let hover_bg = state_layer_hover(p, false);
        let q = self.rail_search_query.trim().to_ascii_lowercase();
        let searching = !q.is_empty();
        let mut clicked_selection: Option<String> = None;
        let mut clicked_new = false;
        let mut clear_default = false;
        let mut copied_route: Option<String> = None;
        #[cfg(test)]
        {
            LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow_mut().clear());
            LAST_CUSTOM_ROUTE_ROWS.with(|slot| slot.borrow_mut().clear());
        }

        let now = Instant::now();
        if let Some((_, until)) = &self.copied_route {
            if now >= *until {
                self.copied_route = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }

        let filtered_custom: Vec<&RouterRouteDto> = custom_routes
            .iter()
            .copied()
            .filter(|r| {
                if q.is_empty() {
                    return true;
                }
                let name_hit = r.name.to_ascii_lowercase().contains(&q);
                let model_hit = r
                    .candidates
                    .iter()
                    .any(|cand| cand.model.to_ascii_lowercase().contains(&q));
                let alias_hit = snap
                    .router_cfg
                    .aliases
                    .iter()
                    .any(|(k, v)| v == &r.name && k.to_ascii_lowercase().contains(&q));
                name_hit || model_hit || alias_hit
            })
            .collect();

        let filtered_auto: Vec<&RouterRouteDto> = auto_routes
            .iter()
            .copied()
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.candidates
                        .iter()
                        .any(|cand| cand.model.to_ascii_lowercase().contains(&q))
            })
            .collect();

        ui.row().w(ROUTE_RAIL_W + 1.0).h_fill().children(|ui| {
            ui.column()
                .w(ROUTE_RAIL_W)
                .h_fill()
                .bg(c(p.surface_container))
                .children(|ui| {
                    // Top search + `+ 新建`
                    ui.row()
                        .w_fill()
                        .p(10.0)
                        .gap(6.0)
                        .items_center()
                        .children(|ui| {
                            ui.row().w_fill().min_w(0.0).children(|ui| {
                                ui.text_input(&mut self.rail_search_query)
                                    .placeholder("搜索线路或模型…")
                                    .icon(IconName::Search)
                                    .clearable()
                                    .w_fill();
                            });
                            if !read_only && ui.button("+ 新建").primary().clicked() {
                                clicked_new = true;
                            }
                        });
                    hairline_h(ui, p);

                    // Scrollable route list
                    scroll_column(ui).px(8.0).py(8.0).gap(4.0).children(|ui| {
                        ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!("自定义线路（{}）", filtered_custom.len()),
                            )
                            .font_weight(weight(600));
                        });

                        if filtered_custom.is_empty() {
                            ui.row().w_fill().px(8.0).py(6.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    if searching {
                                        "无匹配自定义线路"
                                    } else {
                                        "暂无自定义线路"
                                    },
                                );
                            });
                        }

                        for route in &filtered_custom {
                            let is_sel = !self.composer_open
                                && matches!(resolved, ResolvedRouteSelection::CustomRoute(n) if n == &route.name);
                            let is_def = snap.router_cfg.default_route.as_deref()
                                == Some(route.name.as_str());
                            let alias_cnt = snap
                                .router_cfg
                                .aliases
                                .values()
                                .filter(|v| v.as_str() == route.name.as_str())
                                .count();
                            let raw_strat = snap.router_schema.strategy_label(&route.strategy);
                            let strat = short_strategy_label(&route.strategy, &raw_strat);
                            let sub_line = if alias_cnt > 0 {
                                format!(
                                    "{} 个节点 · {strat} · {alias_cnt} 别名",
                                    route.candidates.len()
                                )
                            } else {
                                format!("{} 个节点 · {strat}", route.candidates.len())
                            };
                            let title_fg = if is_sel {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            };
                            let sub_fg = if is_sel {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            };

                            ui.key(&route.name, |ui| {
                                let mut copy_clicked = false;
                                let is_copied = self
                                    .copied_route
                                    .as_ref()
                                    .is_some_and(|(n, _)| n == &route.name);
                                let (_, resp) = ui
                                    .row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(8.0)
                                    .gap(6.0)
                                    .items_center()
                                    .justify_between()
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .when(is_sel, |d| d.bg(c(p.primary_container)))
                                    .when(!is_sel, |d| d.hover(|h| h.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        // Never call `.overflow_hidden()` on an auto-height column in CPUI,
                                        // or CPUI collapses its layout-axis height to 0px; clip each row instead.
                                        ui.column()
                                            .w_fill()
                                            .min_w(0.0)
                                            .gap(3.0)
                                            .children(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .items_center()
                                                    .gap(6.0)
                                                    .children(|ui| {
                                                        ui.row()
                                                            .w_fill()
                                                            .min_w(0.0)
                                                            .overflow_hidden()
                                                            .children(|ui| {
                                                                mono_text(
                                                                    ui,
                                                                    title_fg,
                                                                    &route.name,
                                                                )
                                                                .font_weight(weight(if is_sel {
                                                                    600
                                                                } else {
                                                                    500
                                                                }))
                                                                .truncate();
                                                            });
                                                        if is_def {
                                                            info_pill(ui, p, "默认");
                                                        }
                                                    });
                                                ui.row()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .overflow_hidden()
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            sub_fg,
                                                            &sub_line,
                                                        )
                                                        .truncate();
                                                    });
                                            });
                                        if route_copy_icon_button(
                                            ui,
                                            p,
                                            &route.name,
                                            is_sel,
                                            is_copied,
                                        ) {
                                            copy_clicked = true;
                                        }
                                    });
                                #[cfg(test)]
                                LAST_CUSTOM_ROUTE_ROWS.with(|slot| {
                                    slot.borrow_mut().push((route.name.clone(), resp.rect()));
                                });
                                pointer_on_hover(ui, &resp);
                                if copy_clicked {
                                    copied_route = Some(route.name.clone());
                                } else if resp.clicked() {
                                    clicked_selection = Some(format!("route::{}", route.name));
                                }
                            });
                        }

                        if standalone_alias_count > 0 {
                            ui.column()
                                .w_fill()
                                .py(4.0)
                                .children(|ui| hairline_h(ui, p));
                            let is_sel = !self.composer_open
                                && matches!(resolved, ResolvedRouteSelection::StandaloneAliases);
                            let (_, resp) = ui
                                .row()
                                .w_fill()
                                .px(10.0)
                                .py(8.0)
                                .gap(8.0)
                                .items_center()
                                .justify_between()
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .when(is_sel, |d| d.bg(c(p.primary_container)))
                                .when(!is_sel, |d| d.hover(|h| h.bg(hover_bg)))
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if is_sel {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        "独立模型别名",
                                    )
                                    .font_weight(weight(500));
                                    subtle_pill(ui, p, standalone_alias_count);
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                clicked_selection = Some("aliases".to_string());
                            }
                        }

                        if !auto_routes.is_empty() {
                            ui.column()
                                .w_fill()
                                .py(4.0)
                                .children(|ui| hairline_h(ui, p));
                            let expanded = self.show_auto_routes || searching;
                            let (_, hdr_resp) = ui
                                .row()
                                .w_fill()
                                .px(8.0)
                                .py(6.0)
                                .gap(6.0)
                                .items_center()
                                .justify_between()
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .hover(|h| h.bg(hover_bg))
                                .children_with_response(|ui| {
                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        ui.icon(if expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(12.0)
                                        .text_color(c(p.text_tertiary));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            format!("自动同步模型（{}）", filtered_auto.len()),
                                        )
                                        .font_weight(weight(600));
                                    });
                                });
                            pointer_on_hover(ui, &hdr_resp);
                            if hdr_resp.clicked() {
                                self.show_auto_routes = !self.show_auto_routes;
                            }

                            if expanded {
                                for route in filtered_auto.iter().take(AUTO_ROUTE_LIMIT) {
                                    let is_sel = !self.composer_open
                                        && matches!(resolved, ResolvedRouteSelection::AutoRoute(n) if n == &route.name);
                                    let is_def = snap.router_cfg.default_route.as_deref()
                                        == Some(route.name.as_str());
                                    let fg = if is_sel {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    };
                                    ui.key(&route.name, |ui| {
                                        let mut copy_clicked = false;
                                        let is_copied = self
                                            .copied_route
                                            .as_ref()
                                            .is_some_and(|(n, _)| n == &route.name);
                                        let (_, resp) = ui
                                            .row()
                                            .w_fill()
                                            .px(10.0)
                                            .py(6.0)
                                            .gap(6.0)
                                            .items_center()
                                            .justify_between()
                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                            .when(is_sel, |d| d.bg(c(p.primary_container)))
                                            .when(!is_sel, |d| d.hover(|h| h.bg(hover_bg)))
                                            .children_with_response(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .items_center()
                                                    .gap(6.0)
                                                    .children(|ui| {
                                                        ui.row()
                                                            .w_fill()
                                                            .min_w(0.0)
                                                            .overflow_hidden()
                                                            .children(|ui| {
                                                                mono_text(ui, fg, &route.name)
                                                                    .truncate();
                                                            });
                                                        if is_def {
                                                            info_pill(ui, p, "默认");
                                                        }
                                                    });
                                                if route_copy_icon_button(
                                                    ui,
                                                    p,
                                                    &route.name,
                                                    is_sel,
                                                    is_copied,
                                                ) {
                                                    copy_clicked = true;
                                                }
                                            });
                                        pointer_on_hover(ui, &resp);
                                        if copy_clicked {
                                            copied_route = Some(route.name.clone());
                                        } else if resp.clicked() {
                                            clicked_selection =
                                                Some(format!("auto::{}", route.name));
                                        }
                                    });
                                }
                                if filtered_auto.len() > AUTO_ROUTE_LIMIT {
                                    ui.row().w_fill().px(10.0).py(4.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            format!(
                                                "仅展示前 {AUTO_ROUTE_LIMIT} 项，请使用顶部搜索定位更多模型"
                                            ),
                                        );
                                    });
                                }
                            }
                        }
                    });

                    // Footer: Current default fallback route
                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .px(12.0)
                        .py(9.0)
                        .items_center()
                        .justify_between()
                        .gap(6.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(1.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, "默认线路");
                                match &snap.router_cfg.default_route {
                                    Some(def) => {
                                        mono_text(ui, p.accent_text(), def)
                                            .font_weight(weight(600))
                                            .truncate();
                                    }
                                    None => {
                                        label(ui, type_scale::CAPTION, p.text_secondary, "未指定");
                                    }
                                }
                            });
                            if !read_only
                                && snap.router_cfg.default_route.is_some()
                                && ui.button("清除").ghost().clicked()
                            {
                                clear_default = true;
                            }
                        });
                });
            hairline_v(ui, p);
        });

        if let Some(ref name) = copied_route {
            ui.copy_text(name);
            self.copied_route = Some((name.clone(), Instant::now() + COPIED_BADGE_DURATION));
            ui.request_repaint_after(COPIED_BADGE_DURATION);
        }

        RouteRailOutcome {
            clicked_selection,
            clicked_new,
            clear_default,
            copied_route,
        }
    }
}
