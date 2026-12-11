//! Inline expandable route composer card (`surface_container_low`) inside `自动备用路线`:
//! - Route name input
//! - `顺次备用` (`failover`) / `按权重分配` (`round_robin`) segmented toggle
//! - `切换到远程服务器备用` (`allow_cross_zone_fallback`) switch
//! - Ordered candidate rows (`#1 主用`, `#2 备用`...) with `供应商 ▾` inline picker (local providers +
//!   `远程服务器`), `模型 ▾` inline searchable model picker + input, format tags, and `↑ / ↓ / ×`.

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    segmented_control, state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::{field_label, format_protocols_line, sheet_error_box};

#[derive(Debug, Clone)]
pub(super) struct CandidateDraftRow {
    pub(super) dto: RouterCandidateDto,
}

impl RouteEditorState {
    pub(super) fn open_new_composer(&mut self, snap: &RouteEditorSnapshot) {
        self.composer_editing_original = None;
        self.composer_name_text.clear();
        self.composer_strategy = "failover".into();
        self.composer_cross_zone = false;
        self.composer_decision = None;
        self.composer_open_provider_picker = None;
        self.composer_open_model_picker = None;
        self.composer_model_filter.clear();
        self.composer_error = None;
        self.composer_candidates = vec![CandidateDraftRow {
            dto: snap.catalog.default_candidate_dto(),
        }];
        self.composer_open = true;
    }

    pub(super) fn open_edit_composer(
        &mut self,
        snap: &RouteEditorSnapshot,
        route: RouterRouteDto,
        promote_from_auto: bool,
    ) {
        self.composer_editing_original = (!promote_from_auto).then(|| route.name.clone());
        self.composer_name_text = route.name;
        self.composer_strategy = if route.strategy == "round_robin" {
            "round_robin".into()
        } else {
            "failover".into()
        };
        self.composer_cross_zone = route.allow_cross_zone_fallback;
        self.composer_decision = route.decision;
        self.composer_open_provider_picker = None;
        self.composer_open_model_picker = None;
        self.composer_model_filter.clear();
        self.composer_error = None;
        let mut rows: Vec<CandidateDraftRow> = route
            .candidates
            .into_iter()
            .map(|dto| CandidateDraftRow { dto })
            .collect();
        if rows.is_empty() {
            rows.push(CandidateDraftRow {
                dto: snap.catalog.default_candidate_dto(),
            });
        }
        self.composer_candidates = rows;
        self.composer_open = true;
    }

    fn save_composed_route(&mut self, tx: &UnboundedSender<Command>, snap: &RouteEditorSnapshot) {
        let name = self.composer_name_text.trim().to_string();
        if name.is_empty() {
            self.composer_error = Some("请填写路线名称".into());
            return;
        }

        let mut candidates: Vec<RouterCandidateDto> = Vec::new();
        for row in &self.composer_candidates {
            let mut dto = row.dto.clone();
            dto.model = dto.model.trim().to_string();
            if dto.model.is_empty() {
                self.composer_error = Some("请为每个节点选择或输入模型名称".into());
                return;
            }
            candidates.push(dto);
        }
        if candidates.is_empty() {
            self.composer_error = Some("一条路线至少需要 1 个候选供应商模型".into());
            return;
        }

        let new_route = RouterRouteDto {
            name: name.clone(),
            strategy: self.composer_strategy.clone(),
            allow_cross_zone_fallback: self.composer_cross_zone,
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: self.composer_decision.clone(),
            candidates,
        };

        let mut next_cfg = snap.router_cfg.clone();
        if let Some(orig) = &self.composer_editing_original {
            next_cfg
                .routes
                .retain(|r| r.name != *orig && r.name != name);
            if next_cfg.default_route.as_deref() == Some(orig.as_str()) {
                next_cfg.default_route = Some(name);
            }
        } else {
            next_cfg.routes.retain(|r| r.name != name);
        }
        next_cfg.routes.insert(0, new_route);

        self.composer_open = false;
        self.composer_error = None;
        self.dispatch_save(tx, snap, next_cfg);
    }

    pub(super) fn render_inline_route_composer(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let is_edit = self.composer_editing_original.is_some();
        let strat_idx = usize::from(self.composer_strategy == "round_robin");
        let total_cands = self.composer_candidates.len();

        let mut swap_indices: Option<(usize, usize)> = None;
        let mut remove_idx: Option<usize> = None;
        let mut add_cand_clicked = false;
        let mut cancel_clicked = false;
        let mut save_clicked = false;

        ui.column()
            .w_fill()
            .p(16.0)
            .gap(12.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.border_strong))
            .children(|ui| {
                // Header + strategy switch
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            if is_edit {
                                "编辑自动备用路线"
                            } else {
                                "新建自动备用路线"
                            },
                        )
                        .font_weight(weight(600));
                        if let Some(idx) =
                            segmented_control(ui, p, &["顺次备用", "按权重分配"], strat_idx)
                        {
                            self.composer_strategy = if idx == 1 {
                                "round_robin".into()
                            } else {
                                "failover".into()
                            };
                        }
                    });

                if let Some(err) = &self.composer_error {
                    sheet_error_box(ui, p, err);
                }

                field_label(
                    ui,
                    p,
                    "路线名称",
                    Some("主模型限流或超时时自动按下方顺序切换备用供应商"),
                );
                ui.text_input(&mut self.composer_name_text)
                    .placeholder("路线名称（供 AI 工具填写的 model 名，例如 claude-main / coding）")
                    .w_fill();

                // Candidate rows
                ui.column().w_fill().gap(8.0).children(|ui| {
                    for idx in 0..total_cands {
                        let is_peer = self.composer_candidates[idx].dto.target.as_deref()
                            == Some("peer")
                            || self.composer_candidates[idx]
                                .dto
                                .peer_id
                                .as_deref()
                                .is_some_and(|s| !s.is_empty());

                        let provider_label = if is_peer {
                            let pid = self.composer_candidates[idx]
                                .dto
                                .peer_id
                                .as_deref()
                                .unwrap_or_default();
                            let pname = snap
                                .catalog
                                .peers
                                .iter()
                                .find(|pr| pr.id == pid)
                                .map(|pr| pr.name.as_str())
                                .unwrap_or(pid);
                            format!("远程服务器：{pname} ▾")
                        } else {
                            let found = snap.catalog.providers.iter().find(|opt| {
                                Some(opt.plugin_id.as_str())
                                    == self.composer_candidates[idx].dto.plugin.as_deref()
                                    && Some(opt.provider_id.as_str())
                                        == self.composer_candidates[idx].dto.provider.as_deref()
                            });
                            let name = found
                                .map(|f| f.name.as_str())
                                .or(self.composer_candidates[idx].dto.provider.as_deref())
                                .unwrap_or("选择供应商");
                            format!("{name} ▾")
                        };

                        let provider_models = if is_peer {
                            &[][..]
                        } else {
                            snap.catalog
                                .providers
                                .iter()
                                .find(|opt| {
                                    Some(opt.plugin_id.as_str())
                                        == self.composer_candidates[idx].dto.plugin.as_deref()
                                        && Some(opt.provider_id.as_str())
                                            == self.composer_candidates[idx].dto.provider.as_deref()
                                })
                                .map_or(&[][..], |opt| opt.models.as_slice())
                        };

                        let proto_tags = if !self.composer_candidates[idx].dto.protocols.is_empty()
                        {
                            self.composer_candidates[idx].dto.protocols.clone()
                        } else if let Some(pr) = &self.composer_candidates[idx].dto.protocol {
                            vec![pr.clone()]
                        } else {
                            Vec::new()
                        };

                        let prov_open = self.composer_open_provider_picker == Some(idx);
                        let model_open = self.composer_open_model_picker == Some(idx);

                        ui.key(idx, |ui| {
                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .gap(8.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(p.surface_container))
                                .border(1.0, c(p.hairline))
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .flex_wrap()
                                        .gap(8.0)
                                        .children(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(260.0)
                                                .items_center()
                                                .flex_wrap()
                                                .gap(6.0)
                                                .children(|ui| {
                                                    if idx == 0 {
                                                        info_pill(ui, p, "#1 主用");
                                                    } else {
                                                        subtle_pill(
                                                            ui,
                                                            p,
                                                            format!("#{} 备用", idx + 1),
                                                        );
                                                    }
                                                    if ui
                                                        .button(&provider_label)
                                                        .outline()
                                                        .small()
                                                        .clicked()
                                                    {
                                                        if self.composer_open_provider_picker
                                                            == Some(idx)
                                                        {
                                                            self.composer_open_provider_picker =
                                                                None;
                                                        } else {
                                                            self.composer_open_provider_picker =
                                                                Some(idx);
                                                            self.composer_open_model_picker = None;
                                                        }
                                                    }
                                                    ui.row().w_fill().min_w(170.0).children(|ui| {
                                                        ui.text_input(
                                                            &mut self.composer_candidates[idx]
                                                                .dto
                                                                .model,
                                                        )
                                                        .placeholder("选择或输入模型 ID…")
                                                        .small()
                                                        .w_fill();
                                                    });
                                                    if !provider_models.is_empty()
                                                        && ui
                                                            .button(format!(
                                                                "模型 ({}) ▾",
                                                                provider_models.len()
                                                            ))
                                                            .ghost()
                                                            .small()
                                                            .clicked()
                                                    {
                                                        if self.composer_open_model_picker
                                                            == Some(idx)
                                                        {
                                                            self.composer_open_model_picker = None;
                                                        } else {
                                                            self.composer_open_model_picker =
                                                                Some(idx);
                                                            self.composer_open_provider_picker =
                                                                None;
                                                            self.composer_model_filter.clear();
                                                        }
                                                    }
                                                    if !proto_tags.is_empty() {
                                                        subtle_pill(
                                                            ui,
                                                            p,
                                                            format_protocols_line(&proto_tags),
                                                        );
                                                    }
                                                });

                                            ui.row().items_center().gap(2.0).children(|ui| {
                                                if ui
                                                    .button("↑")
                                                    .ghost()
                                                    .small()
                                                    .disabled(idx == 0)
                                                    .clicked()
                                                {
                                                    swap_indices = Some((idx - 1, idx));
                                                }
                                                if ui
                                                    .button("↓")
                                                    .ghost()
                                                    .small()
                                                    .disabled(idx + 1 >= total_cands)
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
                                                    .small()
                                                    .disabled(total_cands <= 1)
                                                    .clicked()
                                                {
                                                    remove_idx = Some(idx);
                                                }
                                            });
                                        });

                                    // Inline provider picker panel
                                    if prov_open {
                                        ui.flow().w_fill().pt(4.0).gap(6.0).children(|ui| {
                                            for opt in &snap.catalog.providers {
                                                if ui.button(&opt.name).outline().small().clicked()
                                                {
                                                    let first_m = opt.models.first();
                                                    let protos = first_m
                                                        .filter(|m| !m.protocols.is_empty())
                                                        .map(|m| m.protocols.clone())
                                                        .unwrap_or_else(|| {
                                                            opt.default_protocols.clone()
                                                        });
                                                    let cand = &mut self.composer_candidates[idx];
                                                    let next_model = first_m
                                                        .map(|m| m.id.clone())
                                                        .unwrap_or_else(|| cand.dto.model.clone());
                                                    cand.dto.target = Some("provider".into());
                                                    cand.dto.peer_id = None;
                                                    cand.dto.plugin = Some(opt.plugin_id.clone());
                                                    cand.dto.provider =
                                                        Some(opt.provider_id.clone());
                                                    cand.dto.pool = (opt.default_pool
                                                        != opt.provider_id)
                                                        .then(|| opt.default_pool.clone());
                                                    cand.dto.protocol = (protos.len() == 1)
                                                        .then(|| protos[0].clone());
                                                    cand.dto.protocols = if protos.len() > 1 {
                                                        protos
                                                    } else {
                                                        Vec::new()
                                                    };
                                                    cand.dto.model = next_model;
                                                    self.composer_open_provider_picker = None;
                                                }
                                            }
                                            for peer in &snap.catalog.peers {
                                                let peer_lbl = format!("远程服务器：{}", peer.name);
                                                if ui.button(&peer_lbl).outline().small().clicked()
                                                {
                                                    let cand = &mut self.composer_candidates[idx];
                                                    cand.dto.target = Some("peer".into());
                                                    cand.dto.peer_id = Some(peer.id.clone());
                                                    cand.dto.plugin = None;
                                                    cand.dto.provider = None;
                                                    cand.dto.pool = None;
                                                    self.composer_cross_zone = true;
                                                    self.composer_open_provider_picker = None;
                                                }
                                            }
                                        });
                                    }

                                    // Inline searchable model picker panel
                                    if model_open && !provider_models.is_empty() {
                                        ui.column().w_fill().pt(4.0).gap(6.0).children(|ui| {
                                            ui.text_input(&mut self.composer_model_filter)
                                                .placeholder("筛选该供应商的可用模型…")
                                                .icon(IconName::Search)
                                                .clearable()
                                                .small()
                                                .w_fill();
                                            let q = self
                                                .composer_model_filter
                                                .trim()
                                                .to_ascii_lowercase();
                                            bounded_scroll_box(ui, 180.0).children(|ui| {
                                                ui.flow().w_fill().gap(5.0).children(|ui| {
                                                    for m in provider_models
                                                        .iter()
                                                        .filter(|m| {
                                                            q.is_empty()
                                                                || m.id
                                                                    .to_ascii_lowercase()
                                                                    .contains(&q)
                                                        })
                                                        .take(60)
                                                    {
                                                        let (_, resp) = ui
                                                            .row()
                                                            .px(8.0)
                                                            .py(4.0)
                                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                                            .bg(c(p.surface_container_high))
                                                            .hover(|h| h.bg(hover_bg))
                                                            .children_with_response(|ui| {
                                                                mono_text(
                                                                    ui,
                                                                    p.text_primary,
                                                                    &m.id,
                                                                );
                                                            });
                                                        pointer_on_hover(ui, &resp);
                                                        if resp.clicked() {
                                                            let cand =
                                                                &mut self.composer_candidates[idx];
                                                            cand.dto.model = m.id.clone();
                                                            cand.dto.protocol = (m.protocols.len()
                                                                == 1)
                                                                .then(|| m.protocols[0].clone());
                                                            cand.dto.protocols =
                                                                if m.protocols.len() > 1 {
                                                                    m.protocols.clone()
                                                                } else {
                                                                    Vec::new()
                                                                };
                                                            self.composer_open_model_picker = None;
                                                        }
                                                    }
                                                });
                                            });
                                        });
                                    }
                                });
                        });
                    }
                });

                // Add candidate + cross-zone switch
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(10.0)
                    .children(|ui| {
                        if ui
                            .button("+ 添加备用供应商节点")
                            .outline()
                            .small()
                            .clicked()
                        {
                            add_cand_clicked = true;
                        }
                        ui.row().items_center().gap(8.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "切换到远程服务器备用",
                            );
                            ui.switch(&mut self.composer_cross_zone, "");
                        });
                    });

                hairline_h(ui, p);

                // Footer save/cancel
                ui.row()
                    .w_fill()
                    .pt(4.0)
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        if ui.button("取消").ghost().small().clicked() {
                            cancel_clicked = true;
                        }
                        if ui.button("保存路线").primary().small().clicked() {
                            save_clicked = true;
                        }
                    });
            });

        if let Some((a, b)) = swap_indices
            && b < self.composer_candidates.len()
        {
            self.composer_candidates.swap(a, b);
        }
        if let Some(idx) = remove_idx
            && self.composer_candidates.len() > 1
            && idx < self.composer_candidates.len()
        {
            self.composer_candidates.remove(idx);
            self.composer_open_provider_picker = None;
            self.composer_open_model_picker = None;
        }
        if add_cand_clicked {
            self.composer_candidates.push(CandidateDraftRow {
                dto: snap.catalog.default_candidate_dto(),
            });
        }
        if cancel_clicked {
            self.composer_open = false;
            self.composer_error = None;
        } else if save_clicked {
            self.save_composed_route(tx, snap);
        }
    }
}
