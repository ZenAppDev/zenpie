//! `260px` Left Rail for `模型供应商` (`PageId::Providers`):
//! - Live search input (`搜索供应商或模型…`) with instant clear button
//! - Location filter (`全部 | 本机 | 远程服务器`)
//! - Brand list with colorblind-safe status dots & `已启用/总数` model counters
//! - Remote servers list (`远程服务器（N）`)
//! - Folded `未启用的供应商` section (click a row to inspect or enable in the detail pane)
//! - Footer `+ 自定义供应商` & `插件市场` buttons

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{PeerHealth, PeerInfo};

use super::catalog::ProviderBrandGroup;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, hairline_v, info_pill, label, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, status_color, subtle_pill, weight,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::{plugin_icon_badge, render_plugin_icon};

/// Fixed width of the `模型供应商` left master rail.
pub(super) const PROVIDER_RAIL_W: f32 = 260.0;

pub(super) struct ProviderRailParams<'a> {
    pub(super) live: &'a LiveMatrix,
    pub(super) groups: &'a [ProviderBrandGroup],
    pub(super) peers: &'a [&'a PeerInfo],
    pub(super) inactive_plugins: &'a [&'a InstalledPluginRow],
    pub(super) active_key: &'a str,
    pub(super) custom_plugin_id: Option<String>,
}

pub(super) enum RailAction {
    SelectKey(String),
    ConfirmPlugin {
        id: String,
        host: PluginHost,
        expected_sha256: String,
    },
    OpenCustomStd(Option<String>),
    OpenMarketplace,
}

/// Render the `260px` left master rail on `模型供应商`.
pub(super) fn render_provider_left_rail(
    ui: &mut Ui<'_>,
    p: &Palette,
    search_query: &mut String,
    location_filter: &mut usize,
    inactive_open: &mut bool,
    params: ProviderRailParams<'_>,
) -> Option<RailAction> {
    let hover_bg = state_layer_hover(p, false);
    let is_searching = !search_query.trim().is_empty();
    let show_local = *location_filter != 2;
    let show_remote = *location_filter != 1;
    let mut action: Option<RailAction> = None;

    ui.row().w(PROVIDER_RAIL_W + 1.0).h_fill().children(|ui| {
        ui.column()
            .w(PROVIDER_RAIL_W)
            .h_fill()
            .bg(c(p.surface_container))
            .children(|ui| {
                // Top search & location filter
                ui.column().w_fill().p(10.0).gap(8.0).children(|ui| {
                    ui.text_input(search_query)
                        .placeholder("搜索供应商或模型…")
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                    if let Some(next_loc) =
                        segmented_control(ui, p, &["全部", "本机", "远程服务器"], *location_filter)
                    {
                        *location_filter = next_loc;
                    }
                });
                hairline_h(ui, p);

                // Scrollable brand / remote / inactive list
                scroll_column(ui).px(8.0).py(8.0).gap(4.0).children(|ui| {
                    if show_local {
                        for group in params.groups {
                            let selected = group.key == params.active_key;
                            let title_fg = if selected {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            };
                            let sub_fg = if selected {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            };
                            let status_text = match group.status {
                                Status::Ok => "运行正常",
                                Status::Warn => "限流恢复中",
                                Status::Error => "密钥异常",
                                Status::Idle => "尚未添加密钥",
                            };
                            let status_fg = if group.status == Status::Idle {
                                sub_fg
                            } else {
                                status_color(p, group.status)
                            };
                            let models_text = if group.total_models > 0 {
                                format!("{}/{}", group.enabled_models, group.total_models)
                            } else {
                                "0".to_string()
                            };
                            let search_note = (is_searching && group.matched_model_count > 0)
                                .then(|| format!("匹配 {} 个模型", group.matched_model_count));
                            let icon_svg = params.live.plugin_icon_svg(&group.plugin_id);

                            ui.key(&group.key, |ui| {
                                let (_, resp) = ui
                                    .row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(8.0)
                                    .gap(10.0)
                                    .items_center()
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .when(selected, |d| d.bg(c(p.primary_container)))
                                    .when(!selected, |d| d.hover(|h| h.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        // Full-height provider icon badge
                                        plugin_icon_badge(
                                            ui,
                                            p,
                                            icon_svg,
                                            IconName::Cpu,
                                            38.0,
                                            21.0,
                                        );

                                        // Right 2-row info column
                                        ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                            // Row 1: provider name (+ custom badge) on left, status dot on right
                                            ui.row()
                                                .w_fill()
                                                .items_center()
                                                .justify_between()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    ui.row()
                                                        .w_fill()
                                                        .min_w(0.0)
                                                        .items_center()
                                                        .gap(6.0)
                                                        .children(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::BODY,
                                                                title_fg,
                                                                &group.title,
                                                            )
                                                            .font_weight(weight(if selected {
                                                                600
                                                            } else {
                                                                500
                                                            }))
                                                            .truncate();
                                                            if group.is_custom_endpoint {
                                                                subtle_pill(ui, p, "自定义");
                                                            }
                                                        });
                                                    ui.row().items_center().gap(4.0).children(
                                                        |ui| {
                                                            dot(ui, p, group.status);
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                status_fg,
                                                                status_text,
                                                            );
                                                        },
                                                    );
                                                });

                                            // Row 2: key count & model count with small icons + numbers
                                            ui.row().w_fill().items_center().gap(12.0).children(
                                                |ui| {
                                                    ui.row().items_center().gap(4.0).children(
                                                        |ui| {
                                                            ui.icon(IconName::Key)
                                                                .size(11.5)
                                                                .text_color(c(sub_fg));
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                sub_fg,
                                                                group.total_keys,
                                                            )
                                                            .tabular_nums(true);
                                                        },
                                                    );
                                                    ui.row().items_center().gap(4.0).children(
                                                        |ui| {
                                                            ui.icon(IconName::Cube)
                                                                .size(11.5)
                                                                .text_color(c(sub_fg));
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                sub_fg,
                                                                &models_text,
                                                            )
                                                            .tabular_nums(true);
                                                        },
                                                    );
                                                },
                                            );

                                            if let Some(note) = &search_note {
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    if selected {
                                                        p.on_primary_container
                                                    } else {
                                                        p.accent_text()
                                                    },
                                                    note,
                                                )
                                                .font_weight(weight(500));
                                            }
                                        });
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    action = Some(RailAction::SelectKey(group.key.clone()));
                                }
                            });
                        }
                    }

                    // Remote servers section
                    if show_remote && !params.peers.is_empty() {
                        if show_local && !params.groups.is_empty() {
                            ui.column()
                                .w_fill()
                                .py(4.0)
                                .children(|ui| hairline_h(ui, p));
                        }
                        ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!("远程服务器（{}）", params.peers.len()),
                            )
                            .font_weight(weight(600));
                        });
                        for pr in params.peers {
                            let peer_key = format!("peer::{}", pr.id);
                            let selected = params.active_key == peer_key;
                            let st = match pr.health {
                                PeerHealth::Online => Status::Ok,
                                PeerHealth::Degraded => Status::Warn,
                                PeerHealth::Probing => Status::Idle,
                                PeerHealth::Unreachable | _ => Status::Error,
                            };
                            let title_fg = if selected {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            };
                            let sub_fg = if selected {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            };
                            ui.key(&peer_key, |ui| {
                                let (_, resp) = ui
                                    .column()
                                    .w_fill()
                                    .px(10.0)
                                    .py(8.0)
                                    .gap(2.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .when(selected, |d| d.bg(c(p.primary_container)))
                                    .when(!selected, |d| d.hover(|h| h.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_between()
                                            .gap(6.0)
                                            .children(|ui| {
                                                ui.row().w_fill().items_center().gap(7.0).children(
                                                    |ui| {
                                                        dot(ui, p, st);
                                                        label(
                                                            ui,
                                                            type_scale::BODY,
                                                            title_fg,
                                                            &pr.name,
                                                        )
                                                        .font_weight(weight(if selected {
                                                            600
                                                        } else {
                                                            500
                                                        }))
                                                        .truncate();
                                                    },
                                                );
                                                info_pill(
                                                    ui,
                                                    p,
                                                    format!("{} 模型", pr.model_count),
                                                );
                                            });
                                        ui.row().w_fill().pl(14.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                sub_fg,
                                                format!("远程服务器 · {}", zone_label(pr.zone)),
                                            )
                                            .truncate();
                                        });
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    action = Some(RailAction::SelectKey(peer_key.clone()));
                                }
                            });
                        }
                    }

                    // Folded inactive providers
                    if show_local && !params.inactive_plugins.is_empty() {
                        let count = params.inactive_plugins.len();
                        ui.column()
                            .w_fill()
                            .py(4.0)
                            .children(|ui| hairline_h(ui, p));
                        let (_, toggle_resp) = ui
                            .row()
                            .w_fill()
                            .px(8.0)
                            .py(6.0)
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .hover(|h| h.bg(hover_bg))
                            .items_center()
                            .gap(6.0)
                            .children_with_response(|ui| {
                                ui.icon(if *inactive_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(13.0)
                                .text_color(c(p.text_secondary));
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    format!("未启用的供应商（{count}）"),
                                )
                                .font_weight(weight(600));
                            });
                        pointer_on_hover(ui, &toggle_resp);
                        if toggle_resp.clicked() {
                            *inactive_open = !*inactive_open;
                        }

                        if *inactive_open {
                            for pl in params.inactive_plugins {
                                let inactive_key = format!("inactive::{}", pl.id);
                                let selected = params.active_key == inactive_key;
                                let needs_confirm = !pl.pending_reasons.is_empty();
                                let display = if pl.name.trim().is_empty() {
                                    pl.id.as_str()
                                } else {
                                    pl.name.as_str()
                                };
                                let title_fg = if selected {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                };
                                ui.key(&inactive_key, |ui| {
                                    let mut btn_clicked = false;
                                    let (_, resp) = ui
                                        .row()
                                        .w_fill()
                                        .px(10.0)
                                        .py(7.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .when(selected, |d| d.bg(c(p.primary_container)))
                                        .when(!selected, |d| d.hover(|h| h.bg(hover_bg)))
                                        .items_center()
                                        .justify_between()
                                        .gap(6.0)
                                        .children_with_response(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .items_center()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    render_plugin_icon(
                                                        ui,
                                                        params.live.plugin_icon_svg(&pl.id),
                                                        IconName::Cpu,
                                                        15.0,
                                                        if selected {
                                                            p.on_primary_container
                                                        } else {
                                                            p.text_secondary
                                                        },
                                                    );
                                                    ui.column().w_fill().min_w(0.0).children(
                                                        |ui| {
                                                            label(
                                                                ui,
                                                                type_scale::SUB,
                                                                title_fg,
                                                                display,
                                                            )
                                                            .font_weight(weight(if selected {
                                                                600
                                                            } else {
                                                                500
                                                            }))
                                                            .truncate();
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                if needs_confirm {
                                                                    p.warn
                                                                } else if selected {
                                                                    p.on_primary_container
                                                                } else {
                                                                    p.text_tertiary
                                                                },
                                                                if needs_confirm {
                                                                    "待确认权限"
                                                                } else {
                                                                    "已停用"
                                                                },
                                                            );
                                                        },
                                                    );
                                                });
                                            if needs_confirm
                                                && let Some(expected_sha256) = pl.sha256.clone()
                                                && ui.button("确认权限").primary().clicked()
                                            {
                                                btn_clicked = true;
                                                action = Some(RailAction::ConfirmPlugin {
                                                    id: pl.id.clone(),
                                                    host: pl.host,
                                                    expected_sha256,
                                                });
                                            }
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() && !btn_clicked {
                                        action = Some(RailAction::SelectKey(inactive_key.clone()));
                                    }
                                });
                            }
                        }
                    }
                });

                // Footer actions
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .p(10.0)
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(6.0)
                    .children(|ui| {
                        if ui.button("+ 自定义供应商").outline().clicked() {
                            action =
                                Some(RailAction::OpenCustomStd(params.custom_plugin_id.clone()));
                        }
                        if ui.button("插件市场").ghost().clicked() {
                            action = Some(RailAction::OpenMarketplace);
                        }
                    });
            });

        hairline_v(ui, p);
    });

    action
}
