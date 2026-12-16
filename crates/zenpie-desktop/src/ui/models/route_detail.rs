//! Single-mode, instant-response Route Detail canvas (Option B: borderless key-value property
//! rows + unified candidate chain container) inside `PageId::Routing`.
//!
//! Eliminates view/edit mode switching:
//! - Header bar: inline editable route name, copy button, default-route toggle, delete button
//! - Borderless property rows (`显示名称`, `别名`, `推理范围`, `上下文长度`, `路由策略`):
//!   direct instant mutations
//! - Unified candidate chain (`节点顺序` in `route_candidates.rs`): inline pickers + context
//!   window pills (`1M`, `200K`) + compact reasoning range pills + instant reorder/add/delete.

use std::time::Instant;

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{EFFORT_ORDER, RouterConfigDto, RouterRouteDto};

use super::route_catalog::{matches_context_preset, parse_context_tokens_input};
use super::route_editor::{PendingRouterValidationKind, RouteEditorSnapshot, RouteEditorState};
use super::route_schema::build_validate_route_call;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::agents::{effort_display_label, inline_choice_pill};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_chip, mono_text, segmented_control, subtle_pill, weight,
};
use crate::ui::key_sheet::{format_context_tokens, sheet_error_box};

/// Fixed left label column width for the borderless key-value property rows.
const PROPERTY_LABEL_W: f32 = 84.0;

const ROUTE_CONTEXT_PRESETS: &[(Option<u64>, &str)] = &[
    (None, "自动"),
    (Some(128_000), "128K"),
    (Some(200_000), "200K"),
    (Some(256_000), "256K"),
    (Some(512_000), "512K"),
    (Some(1_000_000), "1M"),
];

pub(super) struct DetailRenderOutcome {
    pub(super) set_default: Option<Option<String>>,
    pub(super) delete_route: Option<String>,
    pub(super) copied_route: Option<String>,
}

pub(super) fn short_strategy_label(value: &str, schema_label: &str) -> String {
    match value {
        "failover" => "顺序".to_string(),
        "round_robin" => "轮询".to_string(),
        "random" => "随机".to_string(),
        _ => schema_label.to_string(),
    }
}

fn sanitize_route_candidates(route: &mut RouterRouteDto) {
    for cand in &mut route.candidates {
        cand.model = cand.model.trim().to_string();
        let is_peer = cand.target.as_deref() == Some("peer")
            || cand
                .peer_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if is_peer {
            cand.protocol = None;
            cand.protocols.clear();
        }
    }
}

fn replace_route_in_config(
    base: &RouterConfigDto,
    original_name: &str,
    mut updated: RouterRouteDto,
) -> RouterConfigDto {
    sanitize_route_candidates(&mut updated);
    let new_name = updated.name.clone();
    let mut next = base.clone();
    if let Some(pos) = next.routes.iter().position(|r| r.name == original_name) {
        next.routes[pos] = updated;
    } else {
        next.routes.insert(0, updated);
    }
    if original_name != new_name {
        if next.default_route.as_deref() == Some(original_name) {
            next.default_route = Some(new_name.clone());
        }
        for target in next.aliases.values_mut() {
            if target == original_name {
                *target = new_name.clone();
            }
        }
    }
    next
}

fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

impl RouteEditorState {
    pub(super) fn sync_detail_state_for_route(&mut self, route: &RouterRouteDto) {
        if self.detail_route_key.as_deref() != Some(route.name.as_str()) {
            self.detail_route_key = Some(route.name.clone());
            self.detail_name_input = route.name.clone();
            self.detail_name_was_focused = false;
            self.detail_context_input = route
                .max_context_tokens
                .filter(|&v| v > 0)
                .map(format_context_tokens)
                .unwrap_or_default();
            self.detail_context_was_focused = false;
            self.detail_display_name_input = route.display_name.clone().unwrap_or_default();
            self.detail_display_name_was_focused = false;
            self.detail_error = None;
            self.detail_open_provider_picker = None;
            self.detail_open_model_picker = None;
            self.detail_model_filter.clear();
            self.detail_custom_efforts_picking = false;
            self.route_alias_input.clear();
            self.alias_error = None;
        }
    }

    pub(super) fn commit_instant_route_update(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        original_name: &str,
        updated: RouterRouteDto,
    ) {
        self.detail_error = None;
        let next_cfg = replace_route_in_config(&snap.router_cfg, original_name, updated);
        self.dispatch_save(tx, snap, next_cfg);
    }

    pub(super) fn commit_inline_route_rename(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        raw_name: &str,
    ) {
        let trimmed = raw_name.trim().to_string();
        if trimmed.is_empty() {
            self.detail_error = Some("路线名不能为空".into());
            self.detail_name_input = route.name.clone();
            return;
        }
        if trimmed == route.name {
            self.detail_error = None;
            self.detail_name_input = route.name.clone();
            return;
        }
        let mut updated = route.clone();
        updated.name = trimmed.clone();
        let next_cfg = replace_route_in_config(&snap.router_cfg, &route.name, updated.clone());
        self.detail_error = None;

        if let Some(plugin_id) = snap.router_schema.plugin_id.clone() {
            let validate_call = build_validate_route_call(
                &trimmed,
                &updated.strategy,
                &updated.candidates,
                &snap.router_cfg.routes,
                Some(route.name.as_str()),
            );
            let legacy_persisted = snap.legacy_base.is_some();
            self.start_plugin_validation(
                tx,
                snap,
                plugin_id,
                validate_call,
                PendingRouterValidationKind::Route {
                    next_cfg,
                    editing_original: Some(route.name.clone()),
                    fallback_name: trimmed,
                    legacy_persisted,
                },
            );
        } else {
            if snap
                .router_cfg
                .routes
                .iter()
                .any(|r| r.name == trimmed && r.name != route.name)
            {
                self.detail_error = Some(format!("模型路线 `{trimmed}` 已存在"));
                return;
            }
            self.selected_item = Some(format!("route::{trimmed}"));
            self.detail_route_key = Some(trimmed.clone());
            self.detail_name_input = trimmed;
            self.dispatch_save(tx, snap, next_cfg);
        }
    }

    /// Render the single-mode, instant-response Option B detail view for a custom route.
    pub(super) fn render_single_mode_route_detail(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        read_only: bool,
    ) -> DetailRenderOutcome {
        self.sync_detail_state_for_route(route);

        let is_def = snap.router_cfg.default_route.as_deref() == Some(route.name.as_str());
        let is_validating_route = self.is_validating_route();
        let is_validating_alias = self.is_validating_alias();
        let copied_here = self
            .copied_route
            .as_ref()
            .is_some_and(|(n, until)| n == &route.name && Instant::now() < *until);

        let mut outcome = DetailRenderOutcome {
            set_default: None,
            delete_route: None,
            copied_route: None,
        };
        let mut rename_submit: Option<String> = None;
        let mut context_submit: Option<String> = None;
        let mut display_name_submit: Option<String> = None;
        let mut next_route_mutation: Option<RouterRouteDto> = None;
        let mut add_alias_submit = false;
        let mut delete_alias_key: Option<String> = None;

        // 1. Header Bar
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    if read_only {
                        mono_text(ui, p.text_primary, &route.name)
                            .text_size(18.0)
                            .font_weight(weight(600));
                    } else {
                        let resp = ui
                            .text_input(&mut self.detail_name_input)
                            .placeholder("路线名称")
                            .w(200.0)
                            .response();
                        let focused_now = resp.focused();
                        let blurred = self.detail_name_was_focused && !focused_now;
                        self.detail_name_was_focused = focused_now;
                        if (resp.submitted() || blurred) && !is_validating_route {
                            rename_submit = Some(self.detail_name_input.clone());
                        }
                    }

                    if ui
                        .button("复制路线名")
                        .icon(if copied_here {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .icon_only()
                        .tooltip(if copied_here {
                            "已复制"
                        } else {
                            "复制路线名"
                        })
                        .ghost()
                        .clicked()
                    {
                        outcome.copied_route = Some(route.name.clone());
                    }

                    if read_only && is_def {
                        info_pill(ui, p, "默认");
                    } else if !read_only && is_validating_route {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "校验中…");
                    }
                });

                if !read_only {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        let def_label = if is_def { "★ 默认" } else { "设为默认" };
                        let def_btn = if is_def {
                            ui.button(def_label).outline()
                        } else {
                            ui.button(def_label).ghost()
                        };
                        if def_btn.clicked() {
                            outcome.set_default = Some(if is_def {
                                None
                            } else {
                                Some(route.name.clone())
                            });
                        }
                        if ui
                            .button("删除线路")
                            .icon(IconName::Trash)
                            .icon_only()
                            .tooltip("删除线路")
                            .danger()
                            .ghost()
                            .clicked()
                        {
                            outcome.delete_route = Some(route.name.clone());
                        }
                    });
                }
            });

        hairline_h(ui, p);

        if let Some(err) = self.detail_error.as_deref().or(self.alias_error.as_deref()) {
            sheet_error_box(ui, p, err);
        }

        // 2. Borderless Key-Value Property Rows
        ui.column().w_fill().gap(0.0).children(|ui| {
            // Row 1: 显示名称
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
                    if read_only {
                        let shown = route
                            .display_name
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("—");
                        label(ui, type_scale::BODY, p.text_primary, shown);
                    } else {
                        let resp = ui
                            .text_input(&mut self.detail_display_name_input)
                            .placeholder(&route.name)
                            .w(240.0)
                            .response();
                        let focused_now = resp.focused();
                        let blurred = self.detail_display_name_was_focused && !focused_now;
                        self.detail_display_name_was_focused = focused_now;
                        if resp.submitted() || blurred {
                            display_name_submit = Some(self.detail_display_name_input.clone());
                        }
                    }
                });

            hairline_h(ui, p);

            // Row 2: 别名
            let scoped_aliases: Vec<String> = snap
                .router_cfg
                .aliases
                .iter()
                .filter(|(_, target)| target.as_str() == route.name)
                .map(|(k, _)| k.clone())
                .collect();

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
                        for alias_k in &scoped_aliases {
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
                                        if !read_only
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
                        if read_only {
                            if scoped_aliases.is_empty() {
                                label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                            }
                        } else {
                            let resp = ui
                                .text_input(&mut self.route_alias_input)
                                .placeholder("+ 添加别名…")
                                .w(150.0);
                            if resp.submitted()
                                && !is_validating_alias
                                && !self.route_alias_input.trim().is_empty()
                            {
                                add_alias_submit = true;
                            }
                        }
                    });
                });

            hairline_h(ui, p);

            // Row 3: 推理范围
            let auto_efforts = snap
                .catalog
                .derive_route_reasoning_efforts(&route.candidates);
            let explicit_efforts = zenpie_api::normalize_effort_list(&route.reasoning_efforts);
            let is_custom = !explicit_efforts.is_empty() || self.detail_custom_efforts_picking;
            if !explicit_efforts.is_empty() {
                self.detail_custom_efforts_picking = false;
            }

            ui.row()
                .w_fill()
                .py(10.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "推理范围");
                    });
                    ui.row()
                        .min_w(0.0)
                        .items_center()
                        .flex_wrap()
                        .gap(6.0)
                        .children(|ui| {
                            if !read_only {
                                if let Some(tab) = segmented_control(
                                    ui,
                                    p,
                                    &["自动", "自定义"],
                                    usize::from(is_custom),
                                ) {
                                    let want_custom = tab == 1;
                                    if !want_custom {
                                        self.detail_custom_efforts_picking = false;
                                        if !route.reasoning_efforts.is_empty() {
                                            let mut updated = route.clone();
                                            updated.reasoning_efforts.clear();
                                            next_route_mutation = Some(updated);
                                        }
                                    } else if !is_custom {
                                        if !auto_efforts.is_empty() {
                                            let mut updated = route.clone();
                                            updated.reasoning_efforts = auto_efforts.clone();
                                            next_route_mutation = Some(updated);
                                        } else {
                                            self.detail_custom_efforts_picking = true;
                                        }
                                    }
                                }
                            } else if is_custom {
                                info_pill(ui, p, "自定义");
                            } else {
                                subtle_pill(ui, p, "自动");
                            }

                            if !is_custom {
                                if auto_efforts.is_empty() {
                                    label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                                } else {
                                    let has_both = has_both_off_and_none(&auto_efforts);
                                    for lv in &auto_efforts {
                                        mono_chip(ui, p, effort_display_label(lv, has_both));
                                    }
                                }
                            } else if read_only {
                                let has_both = has_both_off_and_none(&explicit_efforts);
                                for lv in &explicit_efforts {
                                    mono_chip(ui, p, effort_display_label(lv, has_both));
                                }
                            } else {
                                for &level in EFFORT_ORDER {
                                    let selected = explicit_efforts
                                        .iter()
                                        .any(|e| e.eq_ignore_ascii_case(level));
                                    let pill_lbl = effort_display_label(level, true);
                                    if inline_choice_pill(ui, p, &pill_lbl, selected, false) {
                                        let mut next_list = explicit_efforts.clone();
                                        if selected {
                                            if next_list.len() > 1 {
                                                next_list
                                                    .retain(|e| !e.eq_ignore_ascii_case(level));
                                                let mut updated = route.clone();
                                                updated.reasoning_efforts =
                                                    zenpie_api::normalize_effort_list(&next_list);
                                                next_route_mutation = Some(updated);
                                            }
                                        } else {
                                            next_list.push(level.to_string());
                                            self.detail_custom_efforts_picking = false;
                                            let mut updated = route.clone();
                                            updated.reasoning_efforts =
                                                zenpie_api::normalize_effort_list(&next_list);
                                            next_route_mutation = Some(updated);
                                        }
                                    }
                                }
                            }
                        });
                });

            hairline_h(ui, p);

            // Row 4: 上下文长度
            let auto_ctx = snap.catalog.derive_route_context_window(&route.candidates);
            let explicit_ctx = route.max_context_tokens.filter(|&v| v > 0);
            ui.row()
                .w_fill()
                .py(10.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "上下文长度");
                    });
                    ui.row()
                        .min_w(0.0)
                        .items_center()
                        .flex_wrap()
                        .gap(6.0)
                        .children(|ui| {
                            if read_only {
                                let display = explicit_ctx
                                    .or(auto_ctx)
                                    .map(format_context_tokens)
                                    .unwrap_or_else(|| "—".into());
                                mono_chip(ui, p, display);
                            } else {
                                for &(preset_val, preset_lbl) in ROUTE_CONTEXT_PRESETS {
                                    let active = matches_context_preset(explicit_ctx, preset_val);
                                    if inline_choice_pill(ui, p, preset_lbl, active, false)
                                        && explicit_ctx != preset_val
                                    {
                                        self.detail_context_input = preset_val
                                            .map(format_context_tokens)
                                            .unwrap_or_default();
                                        let mut updated = route.clone();
                                        updated.max_context_tokens = preset_val;
                                        next_route_mutation = Some(updated);
                                    }
                                }
                                let ctx_placeholder = auto_ctx
                                    .map(|v| format!("自动 ({})", format_context_tokens(v)))
                                    .unwrap_or_else(|| "自定义，如 1M".into());
                                let resp = ui
                                    .text_input(&mut self.detail_context_input)
                                    .placeholder(&ctx_placeholder)
                                    .w(124.0)
                                    .response();
                                let focused_now = resp.focused();
                                let blurred = self.detail_context_was_focused && !focused_now;
                                self.detail_context_was_focused = focused_now;
                                if resp.submitted() || blurred {
                                    context_submit = Some(self.detail_context_input.clone());
                                }
                            }
                        });
                });

            hairline_h(ui, p);

            // Row 5: 路由策略
            let strategy_opts = snap.router_schema.strategy_options();
            let strat_values: Vec<String> = if strategy_opts.is_empty() {
                vec!["failover".into(), "round_robin".into(), "random".into()]
            } else {
                strategy_opts.iter().map(|o| o.value.clone()).collect()
            };
            let strat_labels: Vec<String> = if strategy_opts.is_empty() {
                vec!["顺序".into(), "轮询".into(), "随机".into()]
            } else {
                strategy_opts
                    .iter()
                    .map(|o| short_strategy_label(&o.value, &o.label))
                    .collect()
            };
            let strat_refs: Vec<&str> = strat_labels.iter().map(String::as_str).collect();
            let active_strat_idx = strat_values
                .iter()
                .position(|v| v.eq_ignore_ascii_case(&route.strategy))
                .unwrap_or(0);

            ui.row()
                .w_fill()
                .py(10.0)
                .items_center()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "路由策略");
                    });
                    if read_only {
                        info_pill(ui, p, strat_refs[active_strat_idx]);
                    } else if let Some(next_idx) =
                        segmented_control(ui, p, &strat_refs, active_strat_idx)
                        && let Some(next_val) = strat_values.get(next_idx)
                        && !next_val.eq_ignore_ascii_case(&route.strategy)
                    {
                        let mut updated = route.clone();
                        updated.strategy = next_val.clone();
                        next_route_mutation = Some(updated);
                    }
                });
        });

        // 3. Unified Candidate Chain Container (节点顺序)
        let candidate_mutation = self.render_unified_candidate_list(ui, p, snap, route, read_only);
        if candidate_mutation.is_some() {
            next_route_mutation = candidate_mutation;
        }

        // Apply mutations immediately
        if !read_only {
            if let Some(new_name) = rename_submit {
                self.commit_inline_route_rename(tx, snap, route, &new_name);
            } else if let Some(updated) = next_route_mutation {
                self.commit_instant_route_update(tx, snap, &route.name, updated);
            } else if let Some(raw_ctx) = context_submit {
                match parse_context_tokens_input(&raw_ctx) {
                    Ok(parsed) => {
                        self.detail_error = None;
                        self.detail_context_input =
                            parsed.map(format_context_tokens).unwrap_or_default();
                        if route.max_context_tokens.filter(|&v| v > 0) != parsed {
                            let mut updated = route.clone();
                            updated.max_context_tokens = parsed;
                            self.commit_instant_route_update(tx, snap, &route.name, updated);
                        }
                    }
                    Err(err) => {
                        self.detail_error = Some(err);
                    }
                }
            } else if let Some(raw_dn) = display_name_submit {
                let normalized = raw_dn.trim().to_string();
                let next_dn = (!normalized.is_empty()).then_some(normalized);
                self.detail_display_name_input = next_dn.clone().unwrap_or_default();
                let current_dn = route
                    .display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if current_dn != next_dn {
                    let mut updated = route.clone();
                    updated.display_name = next_dn;
                    self.commit_instant_route_update(tx, snap, &route.name, updated);
                }
            }
            if add_alias_submit {
                self.editing_alias_original = None;
                self.alias_key_text = self.route_alias_input.trim().to_string();
                self.alias_target_text = route.name.clone();
                self.save_alias(tx, snap);
                if self.alias_error.is_none() {
                    self.route_alias_input.clear();
                }
            }
            if let Some(k_del) = delete_alias_key {
                let mut next = snap.router_cfg.clone();
                next.aliases.remove(&k_del);
                self.dispatch_save(tx, snap, next);
            }
        }

        outcome
    }
}
