//! Unified candidate chain container (`节点顺序`) for the single-mode Option B Route Detail canvas:
//! - One rounded container with 1px internal dividers (no nested cards)
//! - Inline provider / remote-peer selector and searchable model picker (plus custom model entry)
//! - Displays context window capacity pills (e.g. `1M`, `200K`) instead of protocol pills, plus
//!   compact reasoning effort range pills (`low–high`)
//! - Instant reorder (`↑` / `↓`), delete (`×`), and integrated `+ 添加候选节点` footer row.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

use super::route_catalog::{
    RouteModelOption, format_efforts_compact, resolve_provider_display_name,
};
use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, info_pill, label, mono_chip, mono_text,
    pointer_on_hover, state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;
use crate::ui::svg_icon::render_plugin_icon;

/// Maximum width of the inline model ID dropdown trigger inside a candidate row.
pub(super) const CANDIDATE_MODEL_TRIGGER_MAX_W: f32 = 240.0;

pub(super) fn strategy_micro_hint(strategy: &str) -> &'static str {
    match strategy {
        "round_robin" => "轮流分配",
        "random" => "随机选取",
        _ => "按序号依次回退",
    }
}

pub(super) fn candidate_provider_title(
    snap: &RouteEditorSnapshot,
    cand: &RouterCandidateDto,
) -> String {
    let is_peer = cand.target.as_deref() == Some("peer")
        || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
    if is_peer {
        let pid = cand.peer_id.as_deref().unwrap_or("远程服务器");
        let pname = snap
            .catalog
            .peers
            .iter()
            .find(|pr| pr.id == pid)
            .map(|pr| pr.name.as_str())
            .unwrap_or(pid);
        format!("远程服务器：{pname}")
    } else {
        resolve_provider_display_name(&snap.caps, cand.plugin.as_deref(), cand.provider.as_deref())
    }
}

fn candidate_provider_models<'a>(
    snap: &'a RouteEditorSnapshot,
    cand: &RouterCandidateDto,
    is_peer: bool,
) -> &'a [RouteModelOption] {
    if is_peer {
        let pid = cand.peer_id.as_deref().unwrap_or_default();
        snap.catalog
            .peers
            .iter()
            .find(|pr| pr.id == pid)
            .map_or(&[][..], |pr| pr.models.as_slice())
    } else {
        snap.catalog
            .providers
            .iter()
            .find(|opt| {
                Some(opt.plugin_id.as_str()) == cand.plugin.as_deref()
                    && Some(opt.provider_id.as_str()) == cand.provider.as_deref()
            })
            .or_else(|| {
                snap.catalog
                    .providers
                    .iter()
                    .find(|opt| Some(opt.provider_id.as_str()) == cand.provider.as_deref())
            })
            .map_or(&[][..], |opt| opt.models.as_slice())
    }
}

fn candidate_plugin_icon_svg<'a>(
    snap: &'a RouteEditorSnapshot,
    cand: &RouterCandidateDto,
) -> Option<&'a str> {
    if let Some(pid) = cand.plugin.as_deref()
        && let Some(svg) = snap.plugin_icon_svg(pid)
    {
        return Some(svg);
    }
    let provider = cand.provider.as_deref()?;
    snap.catalog
        .providers
        .iter()
        .find(|opt| opt.provider_id == provider)
        .and_then(|opt| snap.plugin_icon_svg(&opt.plugin_id))
}

fn render_candidate_origin_icon(
    ui: &mut Ui<'_>,
    snap: &RouteEditorSnapshot,
    cand: &RouterCandidateDto,
    is_peer: bool,
    icon_size: f32,
    color: u32,
) {
    if is_peer {
        ui.icon(IconName::Server)
            .size(icon_size)
            .text_color(c(color));
    } else {
        render_plugin_icon(
            ui,
            candidate_plugin_icon_svg(snap, cand),
            IconName::Cpu,
            icon_size,
            color,
        );
    }
}

struct PickerVisualStyle {
    bg: cpui::Color,
    border: cpui::Color,
    hover: cpui::Color,
    fg: u32,
    meta_fg: u32,
}

fn picker_chip_style(p: &Palette, selected: bool) -> PickerVisualStyle {
    let accent_border = c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.35 });
    PickerVisualStyle {
        bg: c(if selected {
            p.primary_container
        } else {
            p.surface_container_high
        }),
        border: if selected {
            accent_border
        } else {
            c_alpha(p.hairline, 0.7)
        },
        hover: state_layer_hover(p, selected),
        fg: if selected {
            p.on_primary_container
        } else {
            p.text_primary
        },
        meta_fg: if selected {
            p.on_primary_container
        } else {
            p.text_tertiary
        },
    }
}

pub(super) fn candidate_matches_provider(
    cand: &RouterCandidateDto,
    plugin_id: &str,
    provider_id: &str,
) -> bool {
    let cand_is_peer = cand.target.as_deref() == Some("peer")
        || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
    !cand_is_peer
        && Some(provider_id) == cand.provider.as_deref()
        && cand.plugin.as_deref().is_none_or(|pid| pid == plugin_id)
}

pub(super) fn candidate_matches_peer(cand: &RouterCandidateDto, peer_id: &str) -> bool {
    let cand_is_peer = cand.target.as_deref() == Some("peer")
        || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
    cand_is_peer && Some(peer_id) == cand.peer_id.as_deref()
}

fn picker_trigger_style(p: &Palette, open: bool) -> PickerVisualStyle {
    let accent_border = c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.35 });
    PickerVisualStyle {
        bg: c(if open {
            p.primary_container
        } else {
            p.surface_container_low
        }),
        border: if open { accent_border } else { c(p.hairline) },
        hover: state_layer_hover(p, open),
        fg: if open {
            p.on_primary_container
        } else {
            p.text_primary
        },
        meta_fg: if open {
            p.on_primary_container
        } else {
            p.text_tertiary
        },
    }
}

pub(super) fn render_inline_provider_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &RouteEditorSnapshot,
    cand: &RouterCandidateDto,
) -> Option<RouterCandidateDto> {
    let mut picked: Option<RouterCandidateDto> = None;
    ui.flow().w_fill().pt(2.0).gap(5.0).children(|ui| {
        for opt in &snap.catalog.providers {
            let is_selected = candidate_matches_provider(cand, &opt.plugin_id, &opt.provider_id);
            let st = picker_chip_style(p, is_selected);
            let (_, resp) = ui
                .row()
                .px(8.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .bg(st.bg)
                .border(1.0, st.border)
                .hover(|s| s.bg(st.hover))
                .children_with_response(|ui| {
                    render_plugin_icon(
                        ui,
                        snap.plugin_icon_svg(&opt.plugin_id),
                        IconName::Cpu,
                        14.0,
                        st.fg,
                    );
                    label(ui, type_scale::SUB, st.fg, &opt.name)
                        .font_weight(weight(if is_selected { 600 } else { 400 }));
                    if !opt.models.is_empty() {
                        label(
                            ui,
                            type_scale::CAPTION,
                            st.meta_fg,
                            format!("· {}", opt.models.len()),
                        );
                    }
                    if is_selected {
                        ui.icon(IconName::Check).size(12.0).text_color(c(st.fg));
                    }
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() {
                let first_m = opt.models.first();
                let protos = first_m
                    .filter(|m| !m.protocols.is_empty())
                    .map(|m| m.protocols.clone())
                    .unwrap_or_else(|| opt.default_protocols.clone());
                let mut next_c = cand.clone();
                next_c.target = Some("provider".into());
                next_c.plugin = Some(opt.plugin_id.clone());
                next_c.provider = Some(opt.provider_id.clone());
                next_c.pool =
                    (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone());
                next_c.peer_id = None;
                next_c.protocol = (protos.len() == 1).then(|| protos[0].clone());
                next_c.protocols = if protos.len() > 1 { protos } else { Vec::new() };
                next_c.model = first_m
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| cand.model.clone());
                picked = Some(next_c);
            }
        }
        for peer in &snap.catalog.peers {
            let is_selected = candidate_matches_peer(cand, &peer.id);
            let peer_lbl = format!("远程服务器：{}", peer.name);
            let st = picker_chip_style(p, is_selected);
            let (_, resp) = ui
                .row()
                .px(8.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .bg(st.bg)
                .border(1.0, st.border)
                .hover(|s| s.bg(st.hover))
                .children_with_response(|ui| {
                    ui.icon(IconName::Server).size(14.0).text_color(c(st.fg));
                    label(ui, type_scale::SUB, st.fg, &peer_lbl)
                        .font_weight(weight(if is_selected { 600 } else { 400 }));
                    if peer.model_count > 0 {
                        label(
                            ui,
                            type_scale::CAPTION,
                            st.meta_fg,
                            format!("· {}", peer.model_count),
                        );
                    }
                    if is_selected {
                        ui.icon(IconName::Check).size(12.0).text_color(c(st.fg));
                    }
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() {
                let first_m = peer.models.first();
                let mut next_c = cand.clone();
                next_c.target = Some("peer".into());
                next_c.peer_id = Some(peer.id.clone());
                next_c.plugin = None;
                next_c.provider = None;
                next_c.pool = None;
                next_c.protocol = None;
                next_c.protocols.clear();
                next_c.model = first_m
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| cand.model.clone());
                picked = Some(next_c);
            }
        }
    });
    picked
}

fn render_inline_model_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    filter: &mut String,
    current_model: &str,
    provider_models: &[RouteModelOption],
) -> Option<(String, Option<Vec<String>>)> {
    let mut picked: Option<(String, Option<Vec<String>>)> = None;
    ui.column().w_fill().pt(2.0).gap(6.0).children(|ui| {
        let filter_resp = ui
            .text_input(filter)
            .placeholder("筛选或输入模型 ID，回车应用…")
            .icon(IconName::Search)
            .clearable()
            .w_fill();
        if filter_resp.submitted() {
            let custom_id = filter.trim().to_string();
            if !custom_id.is_empty() {
                let matched_protos = provider_models
                    .iter()
                    .find(|m| m.id == custom_id)
                    .map(|m| m.protocols.clone());
                picked = Some((custom_id, matched_protos));
            }
        }
        if !provider_models.is_empty() {
            let q = filter.trim().to_ascii_lowercase();
            bounded_scroll_box(ui, 180.0).children(|ui| {
                ui.flow().w_fill().gap(5.0).children(|ui| {
                    for m in provider_models
                        .iter()
                        .filter(|m| q.is_empty() || m.id.to_ascii_lowercase().contains(&q))
                        .take(60)
                    {
                        let is_selected = m.id == current_model;
                        let st = picker_chip_style(p, is_selected);
                        let (_, resp) =
                            ui.row()
                                .px(8.0)
                                .py(4.0)
                                .gap(5.0)
                                .items_center()
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .bg(st.bg)
                                .border(1.0, st.border)
                                .hover(|s| s.bg(st.hover))
                                .children_with_response(|ui| {
                                    mono_text(ui, st.fg, &m.id)
                                        .font_weight(weight(if is_selected { 600 } else { 400 }));
                                    if let Some(ctx) = m.context_window {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            st.meta_fg,
                                            format!("· {}", format_context_tokens(ctx)),
                                        );
                                    }
                                    if !m.reasoning_efforts.is_empty() {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            st.meta_fg,
                                            format!(
                                                "· {}",
                                                format_efforts_compact(&m.reasoning_efforts)
                                            ),
                                        );
                                    }
                                    if is_selected {
                                        ui.icon(IconName::Check).size(12.0).text_color(c(st.fg));
                                    }
                                });
                        pointer_on_hover(ui, &resp);
                        if resp.clicked() {
                            picked = Some((m.id.clone(), Some(m.protocols.clone())));
                        }
                    }
                });
            });
        }
    });
    picked
}

pub(super) struct CandidatePickerState<'a> {
    pub(super) open_provider_picker: &'a mut Option<usize>,
    pub(super) open_model_picker: &'a mut Option<usize>,
    pub(super) model_filter: &'a mut String,
}

/// Render the unified rounded candidate list card with inline provider/model pickers,
/// context window pills (`1M`, `200K`), compact reasoning pills, instant reorder/remove,
/// and integrated `+ 添加候选节点` footer row.
pub(super) fn render_unified_candidate_list_with_pickers(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &RouteEditorSnapshot,
    strategy: &str,
    candidates: &[RouterCandidateDto],
    pickers: CandidatePickerState<'_>,
    read_only: bool,
) -> Option<Vec<RouterCandidateDto>> {
    let CandidatePickerState {
        open_provider_picker,
        open_model_picker,
        model_filter,
    } = pickers;
    let total = candidates.len();
    let mut next_candidates: Option<Vec<RouterCandidateDto>> = None;
    let mut swap_indices: Option<(usize, usize)> = None;
    let mut remove_idx: Option<usize> = None;
    let mut add_clicked = false;
    let mut toggled_enabled: Option<(usize, bool)> = None;
    let mut picked_provider: Option<(usize, RouterCandidateDto)> = None;
    let mut picked_model: Option<(usize, String, Option<Vec<String>>)> = None;

    ui.column().w_fill().pt(6.0).gap(8.0).children(|ui| {
        // Section header
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                label(ui, type_scale::SUB, p.text_primary, "节点顺序").font_weight(weight(600));
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    strategy_micro_hint(strategy),
                );
            });

        // Unified rounded list container (`p(1.0)` keeps child fills strictly inside the 1px border)
        ui.column()
            .w_fill()
            .p(1.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.elevated))
            .border(1.0, c(p.hairline))
            .children(|ui| {
                for (idx, cand) in candidates.iter().enumerate() {
                    if idx > 0 {
                        hairline_h(ui, p);
                    }
                    let is_peer = cand.target.as_deref() == Some("peer")
                        || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                    let provider_title = candidate_provider_title(snap, cand);
                    let provider_models = candidate_provider_models(snap, cand, is_peer);
                    let ctx_window = snap.catalog.candidate_context_window(cand);
                    let cand_efforts = snap.catalog.candidate_reasoning_efforts(cand);
                    let prov_open = !read_only && *open_provider_picker == Some(idx);
                    let model_open = !read_only && *open_model_picker == Some(idx);

                    ui.key(idx, |ui| {
                        ui.column()
                            .w_fill()
                            .px(12.0)
                            .py(9.0)
                            .gap(8.0)
                            .children(|ui| {
                                // Main single-line candidate row
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .flex_wrap()
                                    .gap(8.0)
                                    .children(|ui| {
                                        // Left: enable/disable switch + rank + provider selector + model selector
                                        ui.row()
                                            .min_w(0.0)
                                            .items_center()
                                            .flex_wrap()
                                            .gap(8.0)
                                            .children(|ui| {
                                                if !read_only {
                                                    let mut is_enabled = cand.enabled;
                                                    if ui.switch(&mut is_enabled, "").changed() {
                                                        toggled_enabled = Some((idx, is_enabled));
                                                    }
                                                }
                                                if idx == 0 && cand.enabled {
                                                    info_pill(ui, p, "#1");
                                                } else {
                                                    subtle_pill(ui, p, format!("#{}", idx + 1));
                                                }

                                                if read_only {
                                                    ui.row().items_center().gap(6.0).children(
                                                        |ui| {
                                                            render_candidate_origin_icon(
                                                                ui,
                                                                snap,
                                                                cand,
                                                                is_peer,
                                                                15.0,
                                                                p.text_primary,
                                                            );
                                                            label(
                                                                ui,
                                                                type_scale::BODY,
                                                                p.text_primary,
                                                                &provider_title,
                                                            )
                                                            .font_weight(weight(600));
                                                        },
                                                    );
                                                    mono_chip(ui, p, &cand.model);
                                                } else {
                                                    let prov_st = picker_trigger_style(p, prov_open);
                                                    let (_, prov_resp) = ui
                                                        .row()
                                                        .h(28.0)
                                                        .px(8.0)
                                                        .gap(4.0)
                                                        .items_center()
                                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                                        .bg(prov_st.bg)
                                                        .border(1.0, prov_st.border)
                                                        .hover(|s| s.bg(prov_st.hover))
                                                        .children_with_response(|ui| {
                                                            render_candidate_origin_icon(
                                                                ui, snap, cand, is_peer, 15.0,
                                                                prov_st.fg,
                                                            );
                                                            ui.icon(if prov_open {
                                                                IconName::ChevronUp
                                                            } else {
                                                                IconName::ChevronDown
                                                            })
                                                            .size(11.0)
                                                            .text_color(c(prov_st.meta_fg));
                                                        });
                                                    pointer_on_hover(ui, &prov_resp);
                                                    ui.tooltip(&prov_resp, &provider_title);
                                                    if prov_resp.clicked() {
                                                        if *open_provider_picker == Some(idx) {
                                                            *open_provider_picker = None;
                                                        } else {
                                                            *open_provider_picker = Some(idx);
                                                            *open_model_picker = None;
                                                        }
                                                    }

                                                    let has_model = !cand.model.trim().is_empty();
                                                    let model_text = if has_model {
                                                        cand.model.as_str()
                                                    } else {
                                                        "选择模型"
                                                    };
                                                    let model_st =
                                                        picker_trigger_style(p, model_open);
                                                    let model_fg = if model_open || has_model {
                                                        model_st.fg
                                                    } else {
                                                        p.text_tertiary
                                                    };
                                                    let (_, model_resp) = ui
                                                        .row()
                                                        .h(28.0)
                                                        .max_w(CANDIDATE_MODEL_TRIGGER_MAX_W)
                                                        .px(10.0)
                                                        .gap(6.0)
                                                        .items_center()
                                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                                        .bg(model_st.bg)
                                                        .border(1.0, model_st.border)
                                                        .hover(|s| s.bg(model_st.hover))
                                                        .children_with_response(|ui| {
                                                            ui.row()
                                                                .min_w(0.0)
                                                                .max_w(
                                                                    CANDIDATE_MODEL_TRIGGER_MAX_W
                                                                        - 38.0,
                                                                )
                                                                .overflow_hidden()
                                                                .items_center()
                                                                .children(|ui| {
                                                                    if has_model {
                                                                        mono_text(
                                                                            ui, model_fg,
                                                                            model_text,
                                                                        )
                                                                        .w_fill()
                                                                        .truncate();
                                                                    } else {
                                                                        label(
                                                                            ui,
                                                                            type_scale::SUB,
                                                                            model_fg,
                                                                            model_text,
                                                                        )
                                                                        .w_fill()
                                                                        .truncate();
                                                                    }
                                                                });
                                                            ui.icon(if model_open {
                                                                IconName::ChevronUp
                                                            } else {
                                                                IconName::ChevronDown
                                                            })
                                                            .size(11.0)
                                                            .text_color(c(model_st.meta_fg));
                                                        });
                                                    pointer_on_hover(ui, &model_resp);
                                                    if has_model {
                                                        ui.tooltip(&model_resp, &cand.model);
                                                    }
                                                    if model_resp.clicked() {
                                                        if *open_model_picker == Some(idx) {
                                                            *open_model_picker = None;
                                                        } else {
                                                            *open_model_picker = Some(idx);
                                                            *open_provider_picker = None;
                                                            model_filter.clear();
                                                        }
                                                    }
                                                }
                                            });

                                        // Right: context window + reasoning range + reorder/delete
                                        ui.row().items_center().flex_wrap().gap(6.0).children(
                                            |ui| {
                                                if let Some(ctx) = ctx_window {
                                                    subtle_pill(
                                                        ui,
                                                        p,
                                                        format_context_tokens(ctx),
                                                    );
                                                }
                                                if !cand_efforts.is_empty() {
                                                    subtle_pill(
                                                        ui,
                                                        p,
                                                        format_efforts_compact(&cand_efforts),
                                                    );
                                                }
                                                if !read_only {
                                                    ui.row().items_center().gap(2.0).children(
                                                        |ui| {
                                                            if ui
                                                                .button("↑")
                                                                .ghost()
                                                                .disabled(idx == 0)
                                                                .clicked()
                                                            {
                                                                swap_indices =
                                                                    Some((idx - 1, idx));
                                                            }
                                                            if ui
                                                                .button("↓")
                                                                .ghost()
                                                                .disabled(idx + 1 >= total)
                                                                .clicked()
                                                            {
                                                                swap_indices =
                                                                    Some((idx, idx + 1));
                                                            }
                                                            if ui
                                                                .button("移除节点")
                                                                .icon(IconName::Close)
                                                                .icon_only()
                                                                .tooltip("移除此候选节点")
                                                                .danger()
                                                                .ghost()
                                                                .disabled(total <= 1)
                                                                .clicked()
                                                            {
                                                                remove_idx = Some(idx);
                                                            }
                                                        },
                                                    );
                                                }
                                            },
                                        );
                                    });

                                if prov_open
                                    && let Some(next_c) =
                                        render_inline_provider_picker(ui, p, snap, cand)
                                {
                                    picked_provider = Some((idx, next_c));
                                    *open_provider_picker = None;
                                }

                                if model_open
                                    && let Some((model_id, protos_opt)) =
                                        render_inline_model_picker(
                                            ui,
                                            p,
                                            model_filter,
                                            &cand.model,
                                            provider_models,
                                        )
                                {
                                    picked_model = Some((idx, model_id, protos_opt));
                                    *open_model_picker = None;
                                    model_filter.clear();
                                }
                            });
                    });
                }

                // Integrated footer row inside the same unified container
                if !read_only {
                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .px(10.0)
                        .py(6.0)
                        .rounded(size::CARD_RADIUS - 2.0)
                        .bg(c(p.surface_container_low))
                        .items_center()
                        .children(|ui| {
                            if ui.button("+ 添加候选节点").ghost().clicked() {
                                add_clicked = true;
                            }
                        });
                }
            });
    });

    if !read_only {
        if let Some((idx, enabled)) = toggled_enabled
            && idx < candidates.len()
        {
            let mut updated = candidates.to_vec();
            updated[idx].enabled = enabled;
            next_candidates = Some(updated);
        } else if let Some((a, b)) = swap_indices
            && b < candidates.len()
        {
            let mut updated = candidates.to_vec();
            updated.swap(a, b);
            *open_provider_picker = None;
            *open_model_picker = None;
            next_candidates = Some(updated);
        } else if let Some(idx) = remove_idx
            && candidates.len() > 1
            && idx < candidates.len()
        {
            let mut updated = candidates.to_vec();
            updated.remove(idx);
            *open_provider_picker = None;
            *open_model_picker = None;
            next_candidates = Some(updated);
        } else if let Some((idx, new_cand)) = picked_provider
            && idx < candidates.len()
        {
            let mut updated = candidates.to_vec();
            updated[idx] = new_cand;
            next_candidates = Some(updated);
        } else if let Some((idx, model_id, protos_opt)) = picked_model
            && idx < candidates.len()
        {
            let mut updated = candidates.to_vec();
            let cand = &mut updated[idx];
            cand.model = model_id;
            let is_peer = cand.target.as_deref() == Some("peer")
                || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
            if is_peer {
                cand.protocol = None;
                cand.protocols.clear();
            } else if let Some(protos) = protos_opt {
                cand.protocol = (protos.len() == 1).then(|| protos[0].clone());
                cand.protocols = if protos.len() > 1 { protos } else { Vec::new() };
            }
            next_candidates = Some(updated);
        } else if add_clicked {
            let mut updated = candidates.to_vec();
            let new_idx = updated.len();
            updated.push(snap.catalog.default_candidate_dto());
            *open_provider_picker = Some(new_idx);
            *open_model_picker = None;
            next_candidates = Some(updated);
        }
    }

    next_candidates
}

impl RouteEditorState {
    /// Render the unified rounded candidate list card for an existing route detail view.
    pub(super) fn render_unified_candidate_list(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        read_only: bool,
    ) -> Option<RouterRouteDto> {
        let next_cands = render_unified_candidate_list_with_pickers(
            ui,
            p,
            snap,
            &route.strategy,
            &route.candidates,
            CandidatePickerState {
                open_provider_picker: &mut self.detail_open_provider_picker,
                open_model_picker: &mut self.detail_open_model_picker,
                model_filter: &mut self.detail_model_filter,
            },
            read_only,
        )?;
        let mut updated = route.clone();
        updated.candidates = next_cands;
        Some(updated)
    }
}
