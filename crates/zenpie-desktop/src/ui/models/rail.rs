use super::catalog::ProviderBrandGroup;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    ContainerDynExt, c, dot, filter_chip, info_pill, label, pointer_on_hover, state_layer_hover,
    status_color, subtle_pill, surface_card, weight,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::{plugin_brand_color, plugin_icon_badge, render_plugin_icon};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{PeerHealth, PeerInfo};

pub struct ProviderGridParams<'a> {
    pub live: &'a LiveMatrix,
    pub groups: &'a [ProviderBrandGroup],
    pub peers: &'a [&'a PeerInfo],
    pub inactive_plugins: &'a [&'a InstalledPluginRow],
}

pub enum GridAction {
    SelectKey(String),
    ConfirmPlugin {
        id: String,
        host: PluginHost,
        expected_sha256: String,
    },
}

#[inline(never)]
fn metric_item(ui: &mut Ui<'_>, p: &Palette, icon: IconName, text: &str) {
    ui.row().items_center().gap(4.0).show(|ui| {
        ui.icon(icon).size(12.0).text_color(c(p.text_secondary));
        label(ui, type_scale::CAPTION, p.text_secondary, text).tabular_nums(true);
    });
}

#[inline(never)]
fn card_grid(ui: &mut Ui<'_>, cols: u32, body: &mut dyn FnMut(&mut Ui<'_>)) {
    ui.grid_cols(cols)
        .w_fill()
        .gap(12.0)
        .items_stretch()
        .show(|ui| body(ui));
}

#[inline(never)]
fn clickable_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    pad: f32,
    gap: f32,
    body: &mut dyn FnMut(&mut Ui<'_>),
) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = surface_card(ui, p)
        .p(pad)
        .gap(gap)
        .hover(|h| h.bg(hover_bg))
        .show_with_response(|ui| body(ui));
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

pub fn render_provider_card_grid(
    ui: &mut Ui<'_>,
    p: &Palette,
    search_query: &mut String,
    location_filter: &mut usize,
    inactive_open: &mut bool,
    params: ProviderGridParams<'_>,
) -> Option<GridAction> {
    let hover_bg = state_layer_hover(p, false);
    let is_searching = !search_query.trim().is_empty();
    let show_local = *location_filter != 2;
    let show_remote = *location_filter != 1;
    let cols = if ui.window_size().0 >= 1220.0 { 3 } else { 2 };
    let mut action = None;

    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| {
            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                let filters = [
                    (
                        0,
                        format!("全部 ({})", params.groups.len() + params.peers.len()),
                    ),
                    (1, format!("本机 ({})", params.groups.len())),
                    (2, format!("远程服务器 ({})", params.peers.len())),
                ];
                for (idx, lbl) in filters {
                    if filter_chip(ui, p, &lbl, *location_filter == idx).clicked() {
                        *location_filter = idx;
                    }
                }
            });
            ui.row().w(280.0).show(|ui| {
                ui.text_input(search_query)
                    .placeholder("搜索供应商或模型…")
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill();
            });
        });

    if show_local && !params.groups.is_empty() {
        card_grid(ui, cols, &mut |ui| {
            for group in params.groups {
                let status_text = match group.status {
                    Status::Ok => "运行正常",
                    Status::Warn => "限流恢复中",
                    Status::Error => "密钥异常",
                    Status::Idle => "尚未添加密钥",
                };
                let status_fg = if group.status == Status::Idle {
                    p.text_secondary
                } else {
                    status_color(p, group.status)
                };
                let models_text = if group.total_models > 0 {
                    format!("{}/{} 模型", group.enabled_models, group.total_models)
                } else {
                    "0 模型".into()
                };
                let keys_text = format!("{} 密钥", group.total_keys);
                let search_note = (is_searching && group.matched_model_count > 0)
                    .then(|| format!("匹配 {} 个模型", group.matched_model_count));
                let icon_svg = params.live.plugin_icon_svg(&group.plugin_id);

                ui.key(&group.key, |ui| {
                    let clicked = clickable_card(ui, p, 16.0, 12.0, &mut |ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(10.0)
                            .show(|ui| {
                                plugin_icon_badge(
                                    ui,
                                    p,
                                    &group.plugin_id,
                                    icon_svg,
                                    IconName::Cpu,
                                    38.0,
                                    21.0,
                                );
                                ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                    ui.row().w_fill().min_w(0.0).items_center().gap(6.0).show(
                                        |ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                &group.title,
                                            )
                                            .font_weight(weight(600))
                                            .truncate();
                                            if group.is_custom_endpoint {
                                                subtle_pill(ui, p, "自定义");
                                            }
                                        },
                                    );
                                    ui.row().items_center().gap(5.0).show(|ui| {
                                        dot(ui, p, group.status);
                                        label(ui, type_scale::CAPTION, status_fg, status_text);
                                    });
                                });
                            });
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                ui.row().items_center().gap(12.0).show(|ui| {
                                    metric_item(ui, p, IconName::Key, &keys_text);
                                    metric_item(ui, p, IconName::Cube, &models_text);
                                });
                                if let Some(note) = &search_note {
                                    label(ui, type_scale::CAPTION, p.accent_text(), note)
                                        .font_weight(weight(500));
                                }
                            });
                    });
                    if clicked {
                        action = Some(GridAction::SelectKey(group.key.clone()));
                    }
                });
            }
        });
    }

    if show_remote && !params.peers.is_empty() {
        ui.column().w_fill().gap(8.0).show(|ui| {
            label(
                ui,
                type_scale::CAPTION,
                p.text_tertiary,
                format!("远程服务器（{}）", params.peers.len()),
            )
            .font_weight(weight(600));
            card_grid(ui, cols, &mut |ui| {
                for pr in params.peers {
                    let peer_key = format!("peer::{}", pr.id);
                    let st = match pr.health {
                        PeerHealth::Online => Status::Ok,
                        PeerHealth::Degraded => Status::Warn,
                        PeerHealth::Probing => Status::Idle,
                        PeerHealth::Unreachable | _ => Status::Error,
                    };
                    ui.key(&peer_key, |ui| {
                        if clickable_card(ui, p, 16.0, 8.0, &mut |ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.row().w_fill().min_w(0.0).items_center().gap(7.0).show(
                                        |ui| {
                                            dot(ui, p, st);
                                            label(ui, type_scale::BODY, p.text_primary, &pr.name)
                                                .font_weight(weight(600))
                                                .truncate();
                                        },
                                    );
                                    info_pill(ui, p, format!("{} 模型", pr.model_count));
                                });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                format!("远程服务器 · {}", zone_label(pr.zone)),
                            )
                            .truncate();
                        }) {
                            action = Some(GridAction::SelectKey(peer_key.clone()));
                        }
                    });
                }
            });
        });
    }

    if show_local && !params.inactive_plugins.is_empty() {
        ui.column().w_fill().gap(8.0).show(|ui| {
            let (_, resp) = ui
                .row()
                .px(6.0)
                .py(4.0)
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .hover(|h| h.bg(hover_bg))
                .items_center()
                .gap(6.0)
                .show_with_response(|ui| {
                    let icon = if *inactive_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    };
                    ui.icon(icon).size(13.0).text_color(c(p.text_secondary));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!("未启用的供应商（{}）", params.inactive_plugins.len()),
                    )
                    .font_weight(weight(600));
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() {
                *inactive_open = !*inactive_open;
            }

            if *inactive_open {
                card_grid(ui, cols, &mut |ui| {
                    for pl in params.inactive_plugins {
                        let key = format!("inactive::{}", pl.id);
                        let needs_confirm = !pl.pending_reasons.is_empty();
                        let display = if pl.name.trim().is_empty() {
                            pl.id.as_str()
                        } else {
                            pl.name.as_str()
                        };
                        ui.key(&key, |ui| {
                            let mut btn_clicked = false;
                            let clicked = clickable_card(ui, p, 14.0, 0.0, &mut |ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .show(|ui| {
                                        ui.row().w_fill().min_w(0.0).items_center().gap(8.0).show(
                                            |ui| {
                                                render_plugin_icon(
                                                    ui,
                                                    params.live.plugin_icon_svg(&pl.id),
                                                    IconName::Cpu,
                                                    16.0,
                                                    plugin_brand_color(&pl.id)
                                                        .unwrap_or(p.text_secondary),
                                                );
                                                ui.column().w_fill().min_w(0.0).show(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_primary,
                                                        display,
                                                    )
                                                    .font_weight(weight(600))
                                                    .truncate();
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        if needs_confirm {
                                                            p.warn
                                                        } else {
                                                            p.text_tertiary
                                                        },
                                                        if needs_confirm {
                                                            "待确认权限"
                                                        } else {
                                                            "已停用"
                                                        },
                                                    );
                                                });
                                            },
                                        );
                                        if needs_confirm
                                            && let Some(sha) = pl.sha256.clone()
                                            && ui.button("确认权限").primary().clicked()
                                        {
                                            btn_clicked = true;
                                            action = Some(GridAction::ConfirmPlugin {
                                                id: pl.id.clone(),
                                                host: pl.host,
                                                expected_sha256: sha,
                                            });
                                        }
                                    });
                            });
                            if clicked && !btn_clicked {
                                action = Some(GridAction::SelectKey(key.clone()));
                            }
                        });
                    }
                });
            }
        });
    }
    action
}
