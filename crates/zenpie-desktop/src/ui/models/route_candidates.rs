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
    bounded_scroll_box, c, hairline_h, info_pill, label, mono_chip, mono_text, pointer_on_hover,
    state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;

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

pub(super) fn render_inline_provider_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &RouteEditorSnapshot,
    cand: &RouterCandidateDto,
) -> Option<RouterCandidateDto> {
    let hover_bg = state_layer_hover(p, false);
    let mut picked: Option<RouterCandidateDto> = None;
    ui.flow().w_fill().pt(2.0).gap(5.0).children(|ui| {
        for opt in &snap.catalog.providers {
            let (_, resp) = ui
                .row()
                .px(8.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .bg(c(p.surface_container_high))
                .hover(|s| s.bg(hover_bg))
                .children_with_response(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, &opt.name);
                    if !opt.models.is_empty() {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!("· {}", opt.models.len()),
                        );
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
            let peer_lbl = format!("远程服务器：{}", peer.name);
            let (_, resp) = ui
                .row()
                .px(8.0)
                .py(4.0)
                .gap(5.0)
                .items_center()
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .bg(c(p.surface_container_high))
                .hover(|s| s.bg(hover_bg))
                .children_with_response(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, &peer_lbl);
                    if peer.model_count > 0 {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!("· {}", peer.model_count),
                        );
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
    provider_models: &[RouteModelOption],
) -> Option<(String, Option<Vec<String>>)> {
    let hover_bg = state_layer_hover(p, false);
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
                        let (_, resp) = ui
                            .row()
                            .px(8.0)
                            .py(4.0)
                            .gap(5.0)
                            .items_center()
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(p.surface_container_high))
                            .hover(|s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                mono_text(ui, p.text_primary, &m.id);
                                if let Some(ctx) = m.context_window {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!("· {}", format_context_tokens(ctx)),
                                    );
                                }
                                if !m.reasoning_efforts.is_empty() {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!(
                                            "· {}",
                                            format_efforts_compact(&m.reasoning_efforts)
                                        ),
                                    );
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

impl RouteEditorState {
    /// Render the unified rounded candidate list card with inline provider/model pickers,
    /// context window pills (`1M`, `200K`), compact reasoning pills, instant reorder/remove,
    /// and integrated `+ 添加候选节点` footer row.
    pub(super) fn render_unified_candidate_list(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        read_only: bool,
    ) -> Option<RouterRouteDto> {
        let total = route.candidates.len();
        let mut next_route: Option<RouterRouteDto> = None;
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
                        strategy_micro_hint(&route.strategy),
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
                    for (idx, cand) in route.candidates.iter().enumerate() {
                        if idx > 0 {
                            hairline_h(ui, p);
                        }
                        let is_peer = cand.target.as_deref() == Some("peer")
                            || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                        let provider_title = candidate_provider_title(snap, cand);
                        let provider_models = candidate_provider_models(snap, cand, is_peer);
                        let ctx_window = snap.catalog.candidate_context_window(cand);
                        let cand_efforts = snap.catalog.candidate_reasoning_efforts(cand);
                        let prov_open = !read_only && self.detail_open_provider_picker == Some(idx);
                        let model_open = !read_only && self.detail_open_model_picker == Some(idx);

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
                                                        if ui.switch(&mut is_enabled, "").changed()
                                                        {
                                                            toggled_enabled =
                                                                Some((idx, is_enabled));
                                                        }
                                                    }
                                                    if idx == 0 && cand.enabled {
                                                        info_pill(ui, p, "#1");
                                                    } else {
                                                        subtle_pill(ui, p, format!("#{}", idx + 1));
                                                    }

                                                    if read_only {
                                                        label(
                                                            ui,
                                                            type_scale::BODY,
                                                            p.text_primary,
                                                            &provider_title,
                                                        )
                                                        .font_weight(weight(600));
                                                        mono_chip(ui, p, &cand.model);
                                                    } else {
                                                        if ui
                                                            .button(format!("{provider_title} ▾"))
                                                            .outline()
                                                            .clicked()
                                                        {
                                                            if self.detail_open_provider_picker
                                                                == Some(idx)
                                                            {
                                                                self.detail_open_provider_picker =
                                                                    None;
                                                            } else {
                                                                self.detail_open_provider_picker =
                                                                    Some(idx);
                                                                self.detail_open_model_picker =
                                                                    None;
                                                            }
                                                        }

                                                        let model_btn_label =
                                                            if cand.model.trim().is_empty() {
                                                                "选择模型 ▾".to_string()
                                                            } else {
                                                                format!("{} ▾", cand.model)
                                                            };
                                                        if ui
                                                            .button(&model_btn_label)
                                                            .outline()
                                                            .clicked()
                                                        {
                                                            if self.detail_open_model_picker
                                                                == Some(idx)
                                                            {
                                                                self.detail_open_model_picker =
                                                                    None;
                                                            } else {
                                                                self.detail_open_model_picker =
                                                                    Some(idx);
                                                                self.detail_open_provider_picker =
                                                                    None;
                                                                self.detail_model_filter.clear();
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
                                        self.detail_open_provider_picker = None;
                                    }

                                    if model_open
                                        && let Some((model_id, protos_opt)) =
                                            render_inline_model_picker(
                                                ui,
                                                p,
                                                &mut self.detail_model_filter,
                                                provider_models,
                                            )
                                    {
                                        picked_model = Some((idx, model_id, protos_opt));
                                        self.detail_open_model_picker = None;
                                        self.detail_model_filter.clear();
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
                && idx < route.candidates.len()
            {
                let mut updated = route.clone();
                updated.candidates[idx].enabled = enabled;
                next_route = Some(updated);
            } else if let Some((a, b)) = swap_indices
                && b < route.candidates.len()
            {
                let mut updated = route.clone();
                updated.candidates.swap(a, b);
                self.detail_open_provider_picker = None;
                self.detail_open_model_picker = None;
                next_route = Some(updated);
            } else if let Some(idx) = remove_idx
                && route.candidates.len() > 1
                && idx < route.candidates.len()
            {
                let mut updated = route.clone();
                updated.candidates.remove(idx);
                self.detail_open_provider_picker = None;
                self.detail_open_model_picker = None;
                next_route = Some(updated);
            } else if let Some((idx, new_cand)) = picked_provider
                && idx < route.candidates.len()
            {
                let mut updated = route.clone();
                updated.candidates[idx] = new_cand;
                next_route = Some(updated);
            } else if let Some((idx, model_id, protos_opt)) = picked_model
                && idx < route.candidates.len()
            {
                let mut updated = route.clone();
                let cand = &mut updated.candidates[idx];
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
                next_route = Some(updated);
            } else if add_clicked {
                let mut updated = route.clone();
                let new_idx = updated.candidates.len();
                updated
                    .candidates
                    .push(snap.catalog.default_candidate_dto());
                self.detail_open_provider_picker = Some(new_idx);
                self.detail_open_model_picker = None;
                next_route = Some(updated);
            }
        }

        next_route
    }
}
