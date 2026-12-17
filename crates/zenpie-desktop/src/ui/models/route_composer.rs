//! New-route composer canvas inside `路由与转发`, aligned with the single-mode Option B
//! layout (`route_detail.rs` + `route_candidates.rs`):
//! - Borderless header bar: inline route name input + `新建路线` pill + right-aligned `取消` / `保存路线`
//! - Ordered borderless key-value property rows (`显示名称`, `别名`, `推理范围`, `上下文长度`, `路由策略`)
//! - Shared unified candidate chain container (`节点顺序` in `route_candidates.rs`)
//! - Submits through `router-core`'s `ui-decl#invoke-action` (`validate_route`) before saving.

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

use super::route_candidates::{CandidatePickerState, render_unified_candidate_list_with_pickers};
use super::route_catalog::{DirectModelEntry, parse_context_tokens_input};
use super::route_editor::{PendingRouterValidationKind, RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{
    ContextRowAction, PROPERTY_LABEL_W, ReasoningRowAction, render_context_property_row,
    render_reasoning_property_row, render_strategy_property_row,
};
use super::route_schema::build_validate_route_call;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, hairline_h, label, mono_text, subtle_pill, weight};
use crate::ui::key_sheet::{format_context_tokens, sheet_error_box};

fn unique_copied_route_name(existing_routes: &[RouterRouteDto], preferred: &str) -> String {
    let base = preferred.trim();
    if base.is_empty() {
        return String::new();
    }
    let taken = |cand: &str| {
        existing_routes
            .iter()
            .any(|r| !r.auto_discovered && r.name == cand)
    };
    if !taken(base) {
        return base.to_string();
    }
    let copy = format!("{base}-copy");
    if !taken(&copy) {
        return copy;
    }
    for n in 2..=99 {
        let next = format!("{base}-copy-{n}");
        if !taken(&next) {
            return next;
        }
    }
    copy
}

impl RouteEditorState {
    pub(super) fn reset_composer_state(&mut self) {
        self.composer_open = false;
        self.composer_editing_original = None;
        self.composer_enabled = true;
        self.composer_name_input.clear();
        self.composer_display_name_input.clear();
        self.composer_aliases.clear();
        self.composer_alias_input.clear();
        self.composer_strategy.clear();
        self.composer_max_context_tokens = None;
        self.composer_context_input.clear();
        self.composer_context_was_focused = false;
        self.composer_decision = None;
        self.composer_custom_efforts_enabled = false;
        self.composer_reasoning_efforts.clear();
        self.composer_candidates.clear();
        self.composer_open_provider_picker = None;
        self.composer_open_model_picker = None;
        self.composer_model_filter.clear();
        self.composer_error = None;
    }

    pub(super) fn open_new_composer(&mut self, snap: &RouteEditorSnapshot) {
        self.reset_composer_state();
        self.composer_strategy = snap.router_schema.default_strategy();
        self.composer_candidates = vec![snap.catalog.default_candidate_dto()];
        self.composer_open = true;
    }

    pub(super) fn open_composer_from_direct_model(
        &mut self,
        snap: &RouteEditorSnapshot,
        direct: &DirectModelEntry,
    ) {
        self.open_composer_from_direct_models(snap, std::slice::from_ref(direct));
    }

    pub(super) fn open_composer_from_direct_models(
        &mut self,
        snap: &RouteEditorSnapshot,
        directs: &[DirectModelEntry],
    ) {
        let Some(first) = directs.first() else {
            return;
        };
        self.reset_composer_state();
        self.composer_enabled = true;
        self.composer_name_input =
            unique_copied_route_name(&snap.router_cfg.routes, &first.bare_model_id);
        self.composer_display_name_input = first.display_name.clone().unwrap_or_default();
        self.composer_custom_efforts_enabled = false;
        self.composer_reasoning_efforts.clear();
        self.composer_max_context_tokens = None;
        self.composer_context_input.clear();
        self.composer_strategy = snap
            .router_schema
            .strategy_options()
            .iter()
            .find(|o| o.value.eq_ignore_ascii_case("failover"))
            .map(|o| o.value.clone())
            .unwrap_or_else(|| "failover".into());
        self.composer_candidates = directs
            .iter()
            .map(|direct| {
                let mut cand = direct.candidate.clone();
                cand.enabled = true;
                cand
            })
            .collect();
        self.composer_open = true;
    }

    fn try_add_composer_alias(&mut self) {
        let alias = self.composer_alias_input.trim().to_string();
        if alias.is_empty() {
            return;
        }
        let route_name = self.composer_name_input.trim();
        if !route_name.is_empty() && alias == route_name {
            self.composer_error = Some("模型别名不能与路线名称相同".into());
            return;
        }
        if !self.composer_aliases.iter().any(|a| a == &alias) {
            self.composer_aliases.push(alias);
        }
        self.composer_alias_input.clear();
        self.composer_error = None;
    }

    pub(super) fn save_composed_route(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
    ) {
        let name = self.composer_name_input.trim().to_string();
        if name.is_empty() {
            self.composer_error = Some("请填写路线名称".into());
            return;
        }
        let strategy = {
            let trimmed = self.composer_strategy.trim();
            if trimmed.is_empty() {
                snap.router_schema.default_strategy()
            } else {
                trimmed.to_string()
            }
        };

        let display_name = {
            let trimmed = self.composer_display_name_input.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };

        let max_context_tokens = if self.composer_context_input.trim().is_empty() {
            None
        } else {
            match parse_context_tokens_input(&self.composer_context_input) {
                Ok(parsed) => {
                    self.composer_max_context_tokens = parsed;
                    self.composer_context_input =
                        parsed.map(format_context_tokens).unwrap_or_default();
                    parsed
                }
                Err(err) => {
                    self.composer_error = Some(err);
                    return;
                }
            }
        };

        let mut aliases = self.composer_aliases.clone();
        let pending_alias = self.composer_alias_input.trim().to_string();
        if !pending_alias.is_empty() && !aliases.iter().any(|a| a == &pending_alias) {
            aliases.push(pending_alias);
        }
        if aliases.iter().any(|a| a == &name) {
            self.composer_error = Some("模型别名不能与路线名称相同".into());
            return;
        }

        let mut candidates: Vec<RouterCandidateDto> = Vec::new();
        for row in &self.composer_candidates {
            let mut dto = row.clone();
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
            enabled: self.composer_enabled,
            name: name.clone(),
            display_name,
            max_context_tokens,
            strategy: strategy.clone(),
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
        for alias in aliases {
            next_cfg.aliases.insert(alias, name.clone());
        }
        next_cfg.routes.insert(0, new_route);
        self.composer_error = None;

        if let Some(plugin_id) = snap.router_schema.plugin_id.clone() {
            let validate_call = build_validate_route_call(
                &name,
                &strategy,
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
            self.selected_item = Some(format!("route::{name}"));
            self.reset_composer_state();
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
        let is_validating = self.is_validating_route();
        let mut cancel_clicked = false;
        let mut save_clicked = false;
        let mut add_alias_submit = false;
        let mut delete_alias_key: Option<String> = None;

        // 1. Header Bar (mirrors `route_detail.rs`: inline route name input + right-aligned actions)
        let name_placeholder = snap.router_schema.route_name_placeholder();
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    let mut is_enabled = self.composer_enabled;
                    if ui.switch(&mut is_enabled, "").changed() && !is_validating {
                        self.composer_enabled = is_enabled;
                    }
                    let resp = ui
                        .text_input(&mut self.composer_name_input)
                        .placeholder(&name_placeholder)
                        .w(200.0)
                        .response();
                    if resp.submitted() && !is_validating {
                        save_clicked = true;
                    }
                    subtle_pill(ui, p, "新建路线");
                    if is_validating {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "校验中…");
                    } else if !snap.router_schema.describe_loaded
                        && snap.router_schema.plugin_id.is_some()
                    {
                        subtle_pill(ui, p, "正在同步路由插件表单…");
                    }
                });

                ui.row().items_center().gap(6.0).children(|ui| {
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

        hairline_h(ui, p);

        if let Some(err) = &self.composer_error {
            sheet_error_box(ui, p, err);
        }

        // 2. Borderless Key-Value Property Rows (exact same order & styling as `route_detail.rs`)
        ui.column().w_fill().gap(0.0).children(|ui| {
            // Row 1: 显示名称
            let dn_placeholder = {
                let n = self.composer_name_input.trim();
                if n.is_empty() {
                    "可选，用于列表展示"
                } else {
                    n
                }
            };
            ui.row()
                .w_fill()
                .py(10.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "显示名称");
                    });
                    ui.text_input(&mut self.composer_display_name_input)
                        .placeholder(dn_placeholder)
                        .w(240.0);
                });

            hairline_h(ui, p);

            // Row 2: 别名
            ui.row()
                .w_fill()
                .py(10.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "别名");
                    });
                    ui.flow().min_w(0.0).gap(6.0).children(|ui| {
                        for alias_k in &self.composer_aliases {
                            ui.key(alias_k, |ui| {
                                ui.row()
                                    .px(9.0)
                                    .py(4.0)
                                    .gap(5.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .items_center()
                                    .children(|ui| {
                                        mono_text(ui, p.text_primary, alias_k)
                                            .font_weight(weight(600));
                                        if !is_validating
                                            && ui
                                                .button("移除别名")
                                                .icon(IconName::Close)
                                                .icon_only()
                                                .tooltip("删除此别名")
                                                .ghost()
                                                .clicked()
                                        {
                                            delete_alias_key = Some(alias_k.clone());
                                        }
                                    });
                            });
                        }
                        if !is_validating {
                            let resp = ui
                                .text_input(&mut self.composer_alias_input)
                                .placeholder("+ 添加别名…")
                                .w(150.0);
                            if resp.submitted() && !self.composer_alias_input.trim().is_empty() {
                                add_alias_submit = true;
                            }
                        }
                    });
                });

            hairline_h(ui, p);

            // Row 3: 推理范围
            let auto_efforts = snap
                .catalog
                .derive_route_reasoning_efforts(&self.composer_candidates);
            let explicit_efforts =
                zenpie_api::normalize_effort_list(&self.composer_reasoning_efforts);
            match render_reasoning_property_row(
                ui,
                p,
                &auto_efforts,
                &explicit_efforts,
                self.composer_custom_efforts_enabled,
                is_validating,
                true,
            ) {
                ReasoningRowAction::None => {}
                ReasoningRowAction::SwitchToAuto => {
                    self.composer_custom_efforts_enabled = false;
                    self.composer_reasoning_efforts.clear();
                }
                ReasoningRowAction::SwitchToCustomEmpty => {
                    self.composer_custom_efforts_enabled = true;
                }
                ReasoningRowAction::SetEfforts(efforts) => {
                    self.composer_custom_efforts_enabled = true;
                    self.composer_reasoning_efforts = efforts;
                }
            }

            hairline_h(ui, p);

            // Row 4: 上下文长度
            let auto_ctx = snap
                .catalog
                .derive_route_context_window(&self.composer_candidates);
            let explicit_ctx = self.composer_max_context_tokens.filter(|&v| v > 0);
            match render_context_property_row(
                ui,
                p,
                auto_ctx,
                explicit_ctx,
                &mut self.composer_context_input,
                &mut self.composer_context_was_focused,
                is_validating,
            ) {
                ContextRowAction::None => {}
                ContextRowAction::SelectPreset(preset_val) => {
                    self.composer_max_context_tokens = preset_val;
                    self.composer_error = None;
                }
                ContextRowAction::SubmitInput(raw) => match parse_context_tokens_input(&raw) {
                    Ok(parsed) => {
                        self.composer_max_context_tokens = parsed;
                        self.composer_context_input =
                            parsed.map(format_context_tokens).unwrap_or_default();
                        self.composer_error = None;
                    }
                    Err(err) => {
                        self.composer_error = Some(err);
                    }
                },
            }

            hairline_h(ui, p);

            // Row 5: 路由策略
            if let Some(next_strategy) = render_strategy_property_row(
                ui,
                p,
                &snap.router_schema,
                &self.composer_strategy,
                is_validating,
            ) {
                self.composer_strategy = next_strategy;
            }
        });

        // 3. Shared Unified Candidate Chain Container (节点顺序)
        if let Some(next_cands) = render_unified_candidate_list_with_pickers(
            ui,
            p,
            snap,
            &self.composer_strategy,
            &self.composer_candidates,
            CandidatePickerState {
                open_provider_picker: &mut self.composer_open_provider_picker,
                open_model_picker: &mut self.composer_open_model_picker,
                model_filter: &mut self.composer_model_filter,
            },
            is_validating,
        ) {
            self.composer_candidates = next_cands;
        }

        if let Some(k_del) = delete_alias_key {
            self.composer_aliases.retain(|a| a != &k_del);
        }
        if add_alias_submit {
            self.try_add_composer_alias();
        }
        if cancel_clicked {
            self.reset_composer_state();
        } else if save_clicked {
            self.save_composed_route(tx, snap);
        }
    }
}
