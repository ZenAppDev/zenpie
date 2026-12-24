use super::route_catalog::{
    RouteModelOption, format_efforts_compact, resolve_provider_display_name,
};
use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{is_peer_candidate, set_candidate_protocols};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, info_pill, label, mono_chip, mono_text,
    pointer_on_hover, state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;
use crate::ui::svg_icon::{plugin_brand_color, render_plugin_icon};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

pub const CANDIDATE_MODEL_TRIGGER_MAX_W: f32 = 240.0;

pub fn strategy_micro_hint(strategy: &str) -> &'static str {
    match strategy {
        "round_robin" => "轮流分配",
        "random" => "随机选取",
        _ => "按序号依次回退",
    }
}

pub fn candidate_provider_title(snap: &RouteEditorSnapshot, cand: &RouterCandidateDto) -> String {
    if is_peer_candidate(cand) {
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

pub fn candidate_provider_models<'a>(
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

pub fn candidate_plugin_icon_svg<'a>(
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

pub fn render_candidate_origin_icon(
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
        let tint = cand
            .plugin
            .as_deref()
            .and_then(plugin_brand_color)
            .unwrap_or(color);
        render_plugin_icon(
            ui,
            candidate_plugin_icon_svg(snap, cand),
            IconName::Cpu,
            icon_size,
            tint,
        );
    }
}

pub struct PickerVisualStyle {
    pub bg: cpui::Color,
    pub border: cpui::Color,
    pub hover: cpui::Color,
    pub fg: u32,
    pub meta_fg: u32,
}

fn make_picker_style(
    p: &Palette,
    active: bool,
    inactive_bg: u32,
    dim_border: bool,
) -> PickerVisualStyle {
    let border = if active {
        c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.35 })
    } else if dim_border {
        c_alpha(p.hairline, 0.7)
    } else {
        c(p.hairline)
    };
    PickerVisualStyle {
        bg: c(if active {
            p.primary_container
        } else {
            inactive_bg
        }),
        border,
        hover: state_layer_hover(p, active),
        fg: if active {
            p.on_primary_container
        } else {
            p.text_primary
        },
        meta_fg: if active {
            p.on_primary_container
        } else {
            p.text_tertiary
        },
    }
}

pub fn picker_chip_style(p: &Palette, selected: bool) -> PickerVisualStyle {
    make_picker_style(p, selected, p.surface_container_high, true)
}

pub fn picker_trigger_style(p: &Palette, open: bool) -> PickerVisualStyle {
    make_picker_style(p, open, p.surface_container_low, false)
}

pub fn candidate_matches_provider(
    cand: &RouterCandidateDto,
    plugin_id: &str,
    provider_id: &str,
) -> bool {
    !is_peer_candidate(cand)
        && Some(provider_id) == cand.provider.as_deref()
        && cand.plugin.as_deref().is_none_or(|pid| pid == plugin_id)
}

pub fn candidate_matches_peer(cand: &RouterCandidateDto, peer_id: &str) -> bool {
    is_peer_candidate(cand) && Some(peer_id) == cand.peer_id.as_deref()
}

fn picker_chip(ui: &mut Ui<'_>, st: &PickerVisualStyle, body: impl FnOnce(&mut Ui<'_>)) -> bool {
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
        .show_with_response(body);
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn picker_trigger(
    ui: &mut Ui<'_>,
    st: &PickerVisualStyle,
    open: bool,
    layout: (Option<f32>, f32, f32),
    tip: Option<&str>,
    body: impl FnOnce(&mut Ui<'_>),
) -> bool {
    let (max_w, px, gap) = layout;
    let row = ui.row().h(28.0);
    let row = match max_w {
        Some(w) => row.max_w(w),
        None => row,
    };
    let (_, resp) = row
        .px(px)
        .gap(gap)
        .items_center()
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(st.bg)
        .border(1.0, st.border)
        .hover(|s| s.bg(st.hover))
        .show_with_response(|ui| {
            body(ui);
            ui.icon(if open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .size(11.0)
            .text_color(c(st.meta_fg));
        });
    pointer_on_hover(ui, &resp);
    if let Some(t) = tip {
        ui.tooltip(&resp, t);
    }
    resp.clicked()
}

fn chip_meta_and_check(
    ui: &mut Ui<'_>,
    st: &PickerVisualStyle,
    meta: Option<String>,
    selected: bool,
) {
    if let Some(txt) = meta {
        label(ui, type_scale::CAPTION, st.meta_fg, txt);
    }
    if selected {
        ui.icon(IconName::Check).size(12.0).text_color(c(st.fg));
    }
}

pub fn render_inline_provider_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &RouteEditorSnapshot,
    cand: &RouterCandidateDto,
) -> Option<RouterCandidateDto> {
    let mut picked = None;
    ui.flow().w_fill().pt(2.0).gap(5.0).show(|ui| {
        for opt in &snap.catalog.providers {
            let is_selected = candidate_matches_provider(cand, &opt.plugin_id, &opt.provider_id);
            let st = picker_chip_style(p, is_selected);
            if picker_chip(ui, &st, |ui| {
                render_plugin_icon(
                    ui,
                    snap.plugin_icon_svg(&opt.plugin_id),
                    IconName::Cpu,
                    14.0,
                    plugin_brand_color(&opt.plugin_id).unwrap_or(st.fg),
                );
                label(ui, type_scale::SUB, st.fg, &opt.name).font_weight(weight(if is_selected {
                    600
                } else {
                    400
                }));
                chip_meta_and_check(
                    ui,
                    &st,
                    (!opt.models.is_empty()).then(|| format!("· {}", opt.models.len())),
                    is_selected,
                );
            }) {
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
                set_candidate_protocols(&mut next_c, protos);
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
            if picker_chip(ui, &st, |ui| {
                ui.icon(IconName::Server).size(14.0).text_color(c(st.fg));
                label(ui, type_scale::SUB, st.fg, &peer_lbl).font_weight(weight(if is_selected {
                    600
                } else {
                    400
                }));
                chip_meta_and_check(
                    ui,
                    &st,
                    (peer.model_count > 0).then(|| format!("· {}", peer.model_count)),
                    is_selected,
                );
            }) {
                let mut next_c = cand.clone();
                next_c.target = Some("peer".into());
                next_c.peer_id = Some(peer.id.clone());
                next_c.plugin = None;
                next_c.provider = None;
                next_c.pool = None;
                next_c.protocol = None;
                next_c.protocols.clear();
                next_c.model = peer
                    .models
                    .first()
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| cand.model.clone());
                picked = Some(next_c);
            }
        }
    });
    picked
}

pub fn render_inline_model_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    filter: &mut String,
    current_model: &str,
    provider_models: &[RouteModelOption],
) -> Option<(String, Option<Vec<String>>)> {
    let mut picked = None;
    ui.column().w_fill().pt(2.0).gap(6.0).show(|ui| {
        if ui
            .text_input(filter)
            .placeholder("筛选或输入模型 ID，回车应用…")
            .icon(IconName::Search)
            .clearable()
            .w_fill()
            .submitted()
        {
            let custom_id = filter.trim().to_string();
            if !custom_id.is_empty() {
                let protos = provider_models
                    .iter()
                    .find(|m| m.id == custom_id)
                    .map(|m| m.protocols.clone());
                picked = Some((custom_id, protos));
            }
        }
        if !provider_models.is_empty() {
            let q = filter.trim().to_ascii_lowercase();
            bounded_scroll_box(ui, 180.0).show(|ui| {
                ui.flow().w_fill().gap(5.0).show(|ui| {
                    for m in provider_models
                        .iter()
                        .filter(|m| q.is_empty() || m.id.to_ascii_lowercase().contains(&q))
                        .take(60)
                    {
                        let is_selected = m.id == current_model;
                        let st = picker_chip_style(p, is_selected);
                        if picker_chip(ui, &st, |ui| {
                            mono_text(ui, st.fg, &m.id).font_weight(weight(if is_selected {
                                600
                            } else {
                                400
                            }));
                            if let Some(ctx) = m.context_window {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    st.meta_fg,
                                    format!("· {}", format_context_tokens(ctx)),
                                );
                            }
                            chip_meta_and_check(
                                ui,
                                &st,
                                (!m.reasoning_efforts.is_empty()).then(|| {
                                    format!("· {}", format_efforts_compact(&m.reasoning_efforts))
                                }),
                                is_selected,
                            );
                        }) {
                            picked = Some((m.id.clone(), Some(m.protocols.clone())));
                        }
                    }
                });
            });
        }
    });
    picked
}

pub struct CandidatePickerState<'a> {
    pub open_provider_picker: &'a mut Option<usize>,
    pub open_model_picker: &'a mut Option<usize>,
    pub model_filter: &'a mut String,
}

fn toggle_picker_slot(slot: &mut Option<usize>, other: &mut Option<usize>, idx: usize) -> bool {
    if *slot == Some(idx) {
        *slot = None;
        false
    } else {
        *slot = Some(idx);
        *other = None;
        true
    }
}

pub fn render_unified_candidate_list_with_pickers(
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
    let (mut swap_indices, mut remove_idx, mut add_clicked) = (None, None, false);
    let (mut toggled_enabled, mut picked_provider, mut picked_model) = (None, None, None);

    ui.column().w_fill().pt(6.0).gap(8.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                label(ui, type_scale::SUB, p.text_primary, "节点顺序").font_weight(weight(600));
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    strategy_micro_hint(strategy),
                );
            });
        ui.column()
            .w_fill()
            .p(1.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.elevated))
            .border(1.0, c(p.hairline))
            .show(|ui| {
                for (idx, cand) in candidates.iter().enumerate() {
                    if idx > 0 {
                        hairline_h(ui, p);
                    }
                    let is_peer = is_peer_candidate(cand);
                    let provider_title = candidate_provider_title(snap, cand);
                    let provider_models = candidate_provider_models(snap, cand, is_peer);
                    let ctx_window = snap.catalog.candidate_context_window(cand);
                    let cand_efforts = snap.catalog.candidate_reasoning_efforts(cand);
                    let prov_open = !read_only && *open_provider_picker == Some(idx);
                    let model_open = !read_only && *open_model_picker == Some(idx);

                    ui.key(idx, |ui| {
                        ui.column().w_fill().px(12.0).py(9.0).gap(8.0).show(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.row()
                                        .min_w(0.0)
                                        .items_center()
                                        .flex_wrap()
                                        .gap(8.0)
                                        .show(|ui| {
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
                                                ui.row().items_center().gap(6.0).show(|ui| {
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
                                                });
                                                mono_chip(ui, p, &cand.model);
                                            } else {
                                                let prov_st = picker_trigger_style(p, prov_open);
                                                if picker_trigger(
                                                    ui,
                                                    &prov_st,
                                                    prov_open,
                                                    (None, 8.0, 4.0),
                                                    Some(&provider_title),
                                                    |ui| {
                                                        render_candidate_origin_icon(
                                                            ui, snap, cand, is_peer, 15.0,
                                                            prov_st.fg,
                                                        );
                                                    },
                                                ) {
                                                    toggle_picker_slot(
                                                        open_provider_picker,
                                                        open_model_picker,
                                                        idx,
                                                    );
                                                }
                                                let has_model = !cand.model.trim().is_empty();
                                                let model_text = if has_model {
                                                    cand.model.as_str()
                                                } else {
                                                    "选择模型"
                                                };
                                                let model_st = picker_trigger_style(p, model_open);
                                                let model_fg = if model_open || has_model {
                                                    model_st.fg
                                                } else {
                                                    p.text_tertiary
                                                };
                                                if picker_trigger(
                                                    ui,
                                                    &model_st,
                                                    model_open,
                                                    (
                                                        Some(CANDIDATE_MODEL_TRIGGER_MAX_W),
                                                        10.0,
                                                        6.0,
                                                    ),
                                                    has_model.then_some(cand.model.as_str()),
                                                    |ui| {
                                                        ui.row()
                                                            .min_w(0.0)
                                                            .max_w(
                                                                CANDIDATE_MODEL_TRIGGER_MAX_W
                                                                    - 38.0,
                                                            )
                                                            .overflow_hidden()
                                                            .items_center()
                                                            .show(|ui| {
                                                                if has_model {
                                                                    mono_text(
                                                                        ui, model_fg, model_text,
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
                                                    },
                                                ) && toggle_picker_slot(
                                                    open_model_picker,
                                                    open_provider_picker,
                                                    idx,
                                                ) {
                                                    model_filter.clear();
                                                }
                                            }
                                        });

                                    ui.row().items_center().flex_wrap().gap(6.0).show(|ui| {
                                        if let Some(ctx) = ctx_window {
                                            subtle_pill(ui, p, format_context_tokens(ctx));
                                        }
                                        if !cand_efforts.is_empty() {
                                            subtle_pill(
                                                ui,
                                                p,
                                                format_efforts_compact(&cand_efforts),
                                            );
                                        }
                                        if !read_only {
                                            ui.row().items_center().gap(2.0).show(|ui| {
                                                if ui
                                                    .button("↑")
                                                    .ghost()
                                                    .disabled(idx == 0)
                                                    .clicked()
                                                {
                                                    swap_indices = Some((idx - 1, idx));
                                                }
                                                if ui
                                                    .button("↓")
                                                    .ghost()
                                                    .disabled(idx + 1 >= total)
                                                    .clicked()
                                                {
                                                    swap_indices = Some((idx, idx + 1));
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
                                            });
                                        }
                                    });
                                });

                            if prov_open
                                && let Some(next_c) =
                                    render_inline_provider_picker(ui, p, snap, cand)
                            {
                                picked_provider = Some((idx, next_c));
                                *open_provider_picker = None;
                            }
                            if model_open
                                && let Some((model_id, protos_opt)) = render_inline_model_picker(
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
                if !read_only {
                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .px(10.0)
                        .py(6.0)
                        .rounded(size::CARD_RADIUS - 2.0)
                        .bg(c(p.surface_container_low))
                        .items_center()
                        .show(|ui| {
                            if ui.button("+ 添加候选节点").ghost().clicked() {
                                add_clicked = true;
                            }
                        });
                }
            });
    });

    if read_only {
        return None;
    }
    let mut updated = candidates.to_vec();
    if let Some((idx, enabled)) = toggled_enabled
        && idx < updated.len()
    {
        updated[idx].enabled = enabled;
    } else if let Some((a, b)) = swap_indices
        && b < updated.len()
    {
        updated.swap(a, b);
        *open_provider_picker = None;
        *open_model_picker = None;
    } else if let Some(idx) = remove_idx
        && updated.len() > 1
        && idx < updated.len()
    {
        updated.remove(idx);
        *open_provider_picker = None;
        *open_model_picker = None;
    } else if let Some((idx, new_cand)) = picked_provider
        && idx < updated.len()
    {
        updated[idx] = new_cand;
    } else if let Some((idx, model_id, protos_opt)) = picked_model
        && idx < updated.len()
    {
        let cand = &mut updated[idx];
        cand.model = model_id;
        if is_peer_candidate(cand) {
            cand.protocol = None;
            cand.protocols.clear();
        } else if let Some(protos) = protos_opt {
            set_candidate_protocols(cand, protos);
        }
    } else if add_clicked {
        *open_provider_picker = Some(updated.len());
        *open_model_picker = None;
        updated.push(snap.catalog.default_candidate_dto());
    } else {
        return None;
    }
    Some(updated)
}

impl RouteEditorState {
    pub fn render_unified_candidate_list(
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
