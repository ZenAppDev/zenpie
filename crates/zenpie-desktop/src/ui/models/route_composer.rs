//! Inline expandable route composer card (`surface_container_low`) inside `路由与转发`:
//! - Route metadata fields (`name`, `strategy`, `allow_cross_zone_fallback`, etc.) rendered
//!   generically from `router-core`'s `edit_route` `ActionSpec` via `DeclActionFormState`;
//! - Ordered candidate rows (`#1`, `#2`...) with `供应商 ▾` inline picker (local providers +
//!   `远程服务器`), `模型 ▾` inline searchable model picker + input, format tags, and `↑ / ↓ / ×`;
//! - Submits through `router-core`'s `ui-decl#invoke-action` (`validate_route`) before saving.

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

use super::route_catalog::format_efforts_summary;
use super::route_editor::{PendingRouterValidationKind, RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{
    render_composer_candidate_efforts, render_composer_reasoning_section,
};
use super::route_schema::{build_validate_route_call, route_form_initial_values};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::sheet_error_box;
use crate::ui::plugins::decl_action_form::DeclActionFormState;

#[derive(Debug, Clone)]
pub(super) struct CandidateDraftRow {
    pub(super) dto: RouterCandidateDto,
}

impl RouteEditorState {
    pub(super) fn open_new_composer(&mut self, snap: &RouteEditorSnapshot) {
        self.composer_editing_original = None;
        let initial = route_form_initial_values(&snap.router_schema, None);
        self.composer_form = DeclActionFormState::from_inputs(
            &snap.router_schema.edit_route_inputs,
            &initial,
            Map::new(),
        );
        self.composer_decision = None;
        self.composer_custom_efforts_enabled = false;
        self.composer_reasoning_efforts.clear();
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
        let initial = route_form_initial_values(&snap.router_schema, Some(&route));
        self.composer_form = DeclActionFormState::from_inputs(
            &snap.router_schema.edit_route_inputs,
            &initial,
            Map::new(),
        );
        self.composer_decision = route.decision;
        let normalized_efforts = zenpie_api::normalize_effort_list(&route.reasoning_efforts);
        self.composer_custom_efforts_enabled = !normalized_efforts.is_empty();
        self.composer_reasoning_efforts = normalized_efforts;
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

    pub(super) fn open_edit_composer_adding_backup(
        &mut self,
        snap: &RouteEditorSnapshot,
        route: RouterRouteDto,
    ) {
        self.open_edit_composer(snap, route, false);
        self.composer_candidates.push(CandidateDraftRow {
            dto: snap.catalog.default_candidate_dto(),
        });
    }

    pub(super) fn save_composed_route(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
    ) {
        let values = match self
            .composer_form
            .build_values(&snap.router_schema.edit_route_inputs)
        {
            Ok(v) => v,
            Err(err) => {
                self.composer_error = Some(err);
                return;
            }
        };
        let name = values
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if name.is_empty() {
            self.composer_error = Some("请填写路线名称".into());
            return;
        }
        let strategy = values
            .get("strategy")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| snap.router_schema.default_strategy());
        let allow_cross_zone_fallback = values
            .get("allow_cross_zone_fallback")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut candidates: Vec<RouterCandidateDto> = Vec::new();
        for row in &self.composer_candidates {
            let mut dto = row.dto.clone();
            dto.model = dto.model.trim().to_string();
            if dto.model.is_empty() {
                self.composer_error = Some("请为每个节点选择或输入模型名称".into());
                return;
            }
            let is_peer = dto.target.as_deref() == Some("peer")
                || dto.peer_id.as_deref().is_some_and(|s| !s.trim().is_empty());
            if is_peer {
                // 远程服务器候选交由网关按实时 FederationCatalog 决议直通或跨协议转换，
                // 不静态写死协议，避免 router-core 误将该节点降档到其他供应商之后。
                dto.protocol = None;
                dto.protocols.clear();
            }
            candidates.push(dto);
        }
        if candidates.is_empty() {
            self.composer_error = Some("一条路线至少需要 1 个候选供应商模型".into());
            return;
        }

        let reasoning_efforts = if self.composer_custom_efforts_enabled {
            let norm = zenpie_api::normalize_effort_list(&self.composer_reasoning_efforts);
            if norm.is_empty() {
                self.composer_error =
                    Some("请至少选择一个推理级别，或切换为「自动跟随候选模型（默认）」".into());
                return;
            }
            norm
        } else {
            Vec::new()
        };

        let new_route = RouterRouteDto {
            name: name.clone(),
            strategy: strategy.clone(),
            allow_cross_zone_fallback,
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: self.composer_decision.clone(),
            reasoning_efforts,
            candidates: candidates.clone(),
        };

        let mut next_cfg = snap.router_cfg.clone();
        let editing_original = self.composer_editing_original.clone();
        if let Some(orig) = &editing_original {
            next_cfg
                .routes
                .retain(|r| r.name != *orig && r.name != name);
            if next_cfg.default_route.as_deref() == Some(orig.as_str()) {
                next_cfg.default_route = Some(name.clone());
            }
        } else {
            next_cfg.routes.retain(|r| r.name != name);
        }
        next_cfg.routes.insert(0, new_route);
        self.composer_error = None;

        if let Some(plugin_id) = snap.router_schema.plugin_id.clone() {
            let validate_call = build_validate_route_call(
                &name,
                &strategy,
                allow_cross_zone_fallback,
                &candidates,
                &snap.router_cfg.routes,
                editing_original.as_deref(),
            );
            let legacy_persisted = snap.legacy_base.is_some();
            self.start_plugin_validation(
                tx,
                snap,
                plugin_id,
                validate_call,
                PendingRouterValidationKind::Route {
                    next_cfg,
                    editing_original,
                    fallback_name: name,
                    legacy_persisted,
                },
            );
        } else {
            self.composer_open = false;
            self.composer_editing_original = None;
            self.dispatch_save(tx, snap, next_cfg);
        }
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
        let is_validating = self.is_validating_route();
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
                // Header
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        let header_title = if is_edit {
                            snap.router_schema.edit_route_title.clone()
                        } else {
                            format!("新建 · {}", snap.router_schema.edit_route_title)
                        };
                        label(ui, type_scale::GROUP, p.text_primary, &header_title)
                            .font_weight(weight(600));
                        if !snap.router_schema.describe_loaded
                            && snap.router_schema.plugin_id.is_some()
                        {
                            subtle_pill(ui, p, "正在同步路由插件表单…");
                        }
                    });

                if let Some(err) = &self.composer_error {
                    sheet_error_box(ui, p, err);
                }

                // Generic schema-driven fields from `router-core`'s `edit_route` ActionSpec
                self.composer_form.render(
                    ui,
                    p,
                    "router-edit-route",
                    &snap.router_schema.edit_route_inputs,
                    is_validating,
                );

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
                            let pid = self.composer_candidates[idx]
                                .dto
                                .peer_id
                                .as_deref()
                                .unwrap_or_default();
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
                                    Some(opt.plugin_id.as_str())
                                        == self.composer_candidates[idx].dto.plugin.as_deref()
                                        && Some(opt.provider_id.as_str())
                                            == self.composer_candidates[idx].dto.provider.as_deref()
                                })
                                .map_or(&[][..], |opt| opt.models.as_slice())
                        };

                        let prov_open = self.composer_open_provider_picker == Some(idx);
                        let model_open = self.composer_open_model_picker == Some(idx);
                        let cand_efforts = snap
                            .catalog
                            .candidate_reasoning_efforts(&self.composer_candidates[idx].dto);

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
                                                        info_pill(ui, p, "#1");
                                                    } else {
                                                        subtle_pill(ui, p, format!("#{}", idx + 1));
                                                    }
                                                    if ui
                                                        .button(&provider_label)
                                                        .outline()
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
                                                        .w_fill();
                                                    });
                                                    if !provider_models.is_empty()
                                                        && ui
                                                            .button(format!(
                                                                "模型 ({}) ▾",
                                                                provider_models.len()
                                                            ))
                                                            .ghost()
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
                                                });

                                            ui.row().items_center().gap(2.0).children(|ui| {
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
                                                    .disabled(total_cands <= 1)
                                                    .clicked()
                                                {
                                                    remove_idx = Some(idx);
                                                }
                                            });
                                        });

                                    render_composer_candidate_efforts(ui, p, &cand_efforts);

                                    // Inline provider picker panel
                                    if prov_open {
                                        ui.flow().w_fill().pt(4.0).gap(6.0).children(|ui| {
                                            for opt in &snap.catalog.providers {
                                                if ui.button(&opt.name).outline().clicked() {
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
                                                if ui.button(&peer_lbl).outline().clicked() {
                                                    let first_m = peer.models.first();
                                                    let cand = &mut self.composer_candidates[idx];
                                                    let next_model = first_m
                                                        .map(|m| m.id.clone())
                                                        .unwrap_or_else(|| cand.dto.model.clone());
                                                    cand.dto.target = Some("peer".into());
                                                    cand.dto.peer_id = Some(peer.id.clone());
                                                    cand.dto.plugin = None;
                                                    cand.dto.provider = None;
                                                    cand.dto.pool = None;
                                                    cand.dto.protocol = None;
                                                    cand.dto.protocols.clear();
                                                    cand.dto.model = next_model;
                                                    self.composer_form.bools.insert(
                                                        "allow_cross_zone_fallback".into(),
                                                        true,
                                                    );
                                                    self.composer_open_provider_picker = None;
                                                }
                                            }
                                        });
                                    }

                                    // Inline searchable model picker panel
                                    if model_open && !provider_models.is_empty() {
                                        ui.column().w_fill().pt(4.0).gap(6.0).children(|ui| {
                                            ui.text_input(&mut self.composer_model_filter)
                                                .placeholder(if is_peer {
                                                    "筛选该远程服务器的可用模型…"
                                                } else {
                                                    "筛选该供应商的可用模型…"
                                                })
                                                .icon(IconName::Search)
                                                .clearable()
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
                                                            .items_center()
                                                            .gap(6.0)
                                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                                            .bg(c(p.surface_container_high))
                                                            .hover(|h| h.bg(hover_bg))
                                                            .children_with_response(|ui| {
                                                                mono_text(
                                                                    ui,
                                                                    p.text_primary,
                                                                    &m.id,
                                                                );
                                                                if !m.reasoning_efforts.is_empty() {
                                                                    label(
                                                                        ui,
                                                                        type_scale::CAPTION,
                                                                        p.text_tertiary,
                                                                        format!(
                                                                            "· {}",
                                                                            format_efforts_summary(
                                                                                &m.reasoning_efforts
                                                                            )
                                                                        ),
                                                                    );
                                                                }
                                                            });
                                                        pointer_on_hover(ui, &resp);
                                                        if resp.clicked() {
                                                            let cand =
                                                                &mut self.composer_candidates[idx];
                                                            cand.dto.model = m.id.clone();
                                                            if is_peer {
                                                                cand.dto.protocol = None;
                                                                cand.dto.protocols.clear();
                                                            } else {
                                                                cand.dto.protocol =
                                                                    (m.protocols.len() == 1).then(
                                                                        || m.protocols[0].clone(),
                                                                    );
                                                                cand.dto.protocols =
                                                                    if m.protocols.len() > 1 {
                                                                        m.protocols.clone()
                                                                    } else {
                                                                        Vec::new()
                                                                    };
                                                            }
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

                // Add candidate action
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(10.0)
                    .children(|ui| {
                        if ui
                            .button("+ 添加供应商节点")
                            .outline()
                            .disabled(is_validating)
                            .clicked()
                        {
                            add_cand_clicked = true;
                        }
                    });

                // Route-level reasoning effort range section
                render_composer_reasoning_section(self, ui, p, &snap.catalog, is_validating);

                hairline_h(ui, p);

                // Footer save/cancel
                ui.row()
                    .w_fill()
                    .pt(4.0)
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        if ui.button("取消").ghost().disabled(is_validating).clicked() {
                            cancel_clicked = true;
                        }
                        if ui
                            .button(if is_validating {
                                "校验并保存中…"
                            } else {
                                "保存路线"
                            })
                            .primary()
                            .disabled(is_validating)
                            .clicked()
                        {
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
            self.composer_custom_efforts_enabled = false;
            self.composer_reasoning_efforts.clear();
            self.composer_error = None;
        } else if save_clicked {
            self.save_composed_route(tx, snap);
        }
    }
}
