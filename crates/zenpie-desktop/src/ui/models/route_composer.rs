use super::route_candidates::{CandidatePickerState, render_unified_candidate_list_with_pickers};
use super::route_catalog::{DirectModelEntry, parse_context_tokens_input};
use super::route_detail::sanitize_route_candidates;
use super::route_editor::{PendingRouterValidationKind, RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{
    ContextRowAction, ReasoningRowAction, alias_chip, property_row, render_context_property_row,
    render_reasoning_property_row, render_strategy_property_row, rewrite_route_references,
};
use super::route_schema::build_validate_route_call;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{hairline_h, label, subtle_pill};
use crate::ui::key_sheet::{format_context_tokens, sheet_error_box};
use cpui::Ui;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::RouterRouteDto;

pub fn unique_copied_route_name(existing_routes: &[RouterRouteDto], preferred: &str) -> String {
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
    (2..=99)
        .map(|n| format!("{base}-copy-{n}"))
        .find(|next| !taken(next))
        .unwrap_or(copy)
}

impl RouteEditorState {
    pub fn reset_composer_state(&mut self) {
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

    pub fn open_new_composer(&mut self, snap: &RouteEditorSnapshot) {
        self.reset_composer_state();
        self.composer_strategy = snap.router_schema.default_strategy();
        self.composer_candidates = vec![snap.catalog.default_candidate_dto()];
        self.composer_open = true;
    }

    pub fn open_composer_from_direct_model(
        &mut self,
        snap: &RouteEditorSnapshot,
        direct: &DirectModelEntry,
    ) {
        self.open_composer_from_direct_models(snap, std::slice::from_ref(direct));
    }

    pub fn open_composer_from_direct_models(
        &mut self,
        snap: &RouteEditorSnapshot,
        directs: &[DirectModelEntry],
    ) {
        let Some(first) = directs.first() else {
            return;
        };
        self.reset_composer_state();
        self.composer_name_input =
            unique_copied_route_name(&snap.router_cfg.routes, &first.bare_model_id);
        self.composer_display_name_input = first.display_name.clone().unwrap_or_default();
        self.composer_strategy = snap
            .router_schema
            .strategy_options()
            .iter()
            .find(|o| o.value.eq_ignore_ascii_case("failover"))
            .map(|o| o.value.clone())
            .unwrap_or_else(|| "failover".into());
        self.composer_candidates = directs
            .iter()
            .map(|d| {
                let mut cand = d.candidate.clone();
                cand.enabled = true;
                cand
            })
            .collect();
        self.composer_open = true;
    }

    pub fn try_add_composer_alias(&mut self) {
        let alias = self.composer_alias_input.trim().to_string();
        if alias.is_empty() {
            return;
        }
        let route_name = self.composer_name_input.trim();
        if !route_name.is_empty() && alias == route_name {
            self.composer_error = Some("模型别名不能与路线名称相同".into());
            return;
        }
        if !self.composer_aliases.contains(&alias) {
            self.composer_aliases.push(alias);
        }
        self.composer_alias_input.clear();
        self.composer_error = None;
    }

    pub fn save_composed_route(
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
            let t = self.composer_strategy.trim();
            if t.is_empty() {
                snap.router_schema.default_strategy()
            } else {
                t.to_string()
            }
        };
        let display_name = {
            let t = self.composer_display_name_input.trim();
            (!t.is_empty()).then(|| t.to_string())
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
        if !pending_alias.is_empty() && !aliases.contains(&pending_alias) {
            aliases.push(pending_alias);
        }
        if aliases.iter().any(|a| a == &name) {
            self.composer_error = Some("模型别名不能与路线名称相同".into());
            return;
        }
        if self.composer_candidates.is_empty() {
            self.composer_error = Some("一条路线至少需要 1 个候选供应商模型".into());
            return;
        }
        if self
            .composer_candidates
            .iter()
            .any(|r| r.model.trim().is_empty())
        {
            self.composer_error = Some("请为每个节点选择或输入模型名称".into());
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
        let mut new_route = RouterRouteDto {
            enabled: self.composer_enabled,
            name: name.clone(),
            display_name,
            max_context_tokens,
            strategy: strategy.clone(),
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: self.composer_decision.clone(),
            reasoning_efforts,
            candidates: self.composer_candidates.clone(),
        };
        sanitize_route_candidates(&mut new_route);

        let mut next_cfg = snap.router_cfg.clone();
        let editing_original = self.composer_editing_original.clone();
        if let Some(orig) = &editing_original {
            next_cfg
                .routes
                .retain(|r| r.name != *orig && r.name != name);
            rewrite_route_references(&mut next_cfg, orig, &name);
        } else {
            next_cfg.routes.retain(|r| r.name != name);
        }
        for alias in aliases {
            next_cfg.aliases.insert(alias, name.clone());
        }
        let candidates = new_route.candidates.clone();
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

    pub fn render_inline_route_composer(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
    ) {
        let is_validating = self.is_validating_route();
        let (mut cancel_clicked, mut save_clicked, mut add_alias_submit) = (false, false, false);
        let mut delete_alias_key = None;
        let name_placeholder = snap.router_schema.route_name_placeholder();

        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .show(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).show(|ui| {
                    let mut is_enabled = self.composer_enabled;
                    if ui.switch(&mut is_enabled, "").changed() && !is_validating {
                        self.composer_enabled = is_enabled;
                    }
                    if ui
                        .text_input(&mut self.composer_name_input)
                        .placeholder(&name_placeholder)
                        .w(200.0)
                        .submitted()
                        && !is_validating
                    {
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
                ui.row().items_center().gap(6.0).show(|ui| {
                    if ui.button("取消").ghost().disabled(is_validating).clicked() {
                        cancel_clicked = true;
                    }
                    let save_lbl = if is_validating {
                        "校验并保存中…"
                    } else {
                        "保存路线"
                    };
                    if ui
                        .button(save_lbl)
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

        ui.column().w_fill().gap(0.0).show(|ui| {
            let dn_placeholder = {
                let n = self.composer_name_input.trim();
                if n.is_empty() {
                    "可选，用于列表展示"
                } else {
                    n
                }
            };
            property_row(ui, p, "显示名称", |ui| {
                ui.text_input(&mut self.composer_display_name_input)
                    .placeholder(dn_placeholder)
                    .w(240.0);
            });
            hairline_h(ui, p);
            property_row(ui, p, "别名", |ui| {
                ui.flow().min_w(0.0).gap(6.0).show(|ui| {
                    for alias_k in &self.composer_aliases {
                        ui.key(alias_k, |ui| {
                            if alias_chip(ui, p, alias_k, !is_validating) {
                                delete_alias_key = Some(alias_k.clone());
                            }
                        });
                    }
                    if !is_validating
                        && ui
                            .text_input(&mut self.composer_alias_input)
                            .placeholder("+ 添加别名…")
                            .w(150.0)
                            .submitted()
                        && !self.composer_alias_input.trim().is_empty()
                    {
                        add_alias_submit = true;
                    }
                });
            });
            hairline_h(ui, p);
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
                    Err(err) => self.composer_error = Some(err),
                },
            }
            hairline_h(ui, p);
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
