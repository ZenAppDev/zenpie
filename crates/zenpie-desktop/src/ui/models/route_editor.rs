//! Tab 1 (`路由线路`) Master-Detail 2-pane workspace inside `PageId::Routing` (`路由与转发`):
//! - Left `260px` master rail (`ROUTE_RAIL_W`): search + `+ 新建`, custom backup routes,
//!   optional unassociated aliases entry, folded auto-synced models, and default route footer
//! - Right single-mode detail canvas (`route_detail.rs`): borderless property rows + unified
//!   instant-response candidate chain (context window pills instead of protocols), plus new-route
//!   composer (`route_composer.rs`) and standalone alias table (`route_aliases.rs`).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderCapabilityInfo, RouterConfigDto, RouterRouteDto};

use super::route_candidates::candidate_provider_title;
use super::route_catalog::{
    RouteCatalog, build_route_catalog, format_efforts_compact, is_legacy_router_only,
    partition_router_routes, router_config_to_legacy_settings,
};
use super::route_composer::CandidateDraftRow;
use super::route_rail::RouteRailParams;
use super::route_schema::{
    RouterUiSchema, apply_validated_alias_response, apply_validated_route_response,
    build_validate_alias_call,
};
use super::routing::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, mono_chip, mono_text, scroll_column,
    subtle_pill, weight,
};
use crate::ui::key_sheet::{PendingHubCall, format_context_tokens};
use crate::ui::plugins::decl_action_form::DeclActionFormState;
use crate::ui::state::LiveMatrix;

/// Fixed width of the `路由线路` left master rail (aligned with `PROVIDER_RAIL_W`).
pub(super) const ROUTE_RAIL_W: f32 = 260.0;

#[derive(Clone, PartialEq)]
pub(super) struct RouteEditorSnapshot {
    pub(super) router_cfg: RouterConfigDto,
    pub(super) legacy_base: Option<Value>,
    pub(super) caps: Vec<ProviderCapabilityInfo>,
    pub(super) catalog: RouteCatalog,
    pub(super) router_schema: RouterUiSchema,
}

/// Target of an in-flight `router-core` `ui-decl#invoke-action` validation call.
#[derive(Debug, Clone)]
pub(super) enum PendingRouterValidationKind {
    Route {
        next_cfg: RouterConfigDto,
        editing_original: Option<String>,
        fallback_name: String,
        legacy_persisted: bool,
    },
    Alias {
        next_cfg: RouterConfigDto,
        editing_original: Option<String>,
        fallback_alias: String,
        fallback_target: String,
        legacy_persisted: bool,
    },
}

#[derive(Debug)]
struct PendingRouterValidation {
    call: PendingHubCall,
    kind: PendingRouterValidationKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResolvedRouteSelection {
    CustomRoute(String),
    AutoRoute(String),
    StandaloneAliases,
    Empty,
}

/// Persistent immediate-mode state for Tab 1 (`路由线路`).
#[derive(Debug, Default)]
pub(super) struct RouteEditorState {
    // Master rail selection & search
    pub(super) selected_item: Option<String>,
    pub(super) rail_search_query: String,
    pub(super) show_auto_routes: bool,
    pub(super) copied_route: Option<(String, Instant)>,
    // Single-mode instant detail canvas (`route_detail.rs`)
    pub(super) detail_route_key: Option<String>,
    pub(super) detail_name_input: String,
    pub(super) detail_name_was_focused: bool,
    pub(super) detail_context_input: String,
    pub(super) detail_context_was_focused: bool,
    pub(super) detail_display_name_input: String,
    pub(super) detail_display_name_was_focused: bool,
    pub(super) detail_error: Option<String>,
    pub(super) detail_open_provider_picker: Option<usize>,
    pub(super) detail_open_model_picker: Option<usize>,
    pub(super) detail_model_filter: String,
    pub(super) detail_custom_efforts_picking: bool,
    // Inline new-route composer (`route_composer.rs`) driven by `router-core`'s `edit_route` ActionSpec
    pub(super) composer_open: bool,
    pub(super) composer_editing_original: Option<String>,
    pub(super) composer_form: DeclActionFormState,
    pub(super) composer_decision: Option<Value>,
    pub(super) composer_custom_efforts_enabled: bool,
    pub(super) composer_reasoning_efforts: Vec<String>,
    pub(super) composer_candidates: Vec<CandidateDraftRow>,
    pub(super) composer_open_provider_picker: Option<usize>,
    pub(super) composer_open_model_picker: Option<usize>,
    pub(super) composer_model_filter: String,
    pub(super) composer_error: Option<String>,
    // Route-scoped quick alias input & standalone alias table (`route_aliases.rs`)
    pub(super) route_alias_input: String,
    pub(super) editing_alias_original: Option<String>,
    pub(super) alias_key_text: String,
    pub(super) alias_target_text: String,
    pub(super) alias_error: Option<String>,
    // In-flight plugin validation (and optional legacy save) call
    pending_validation: Option<PendingRouterValidation>,
}

impl RouteEditorState {
    pub(super) fn build_snapshot(
        live: &LiveMatrix,
        caps: &[ProviderCapabilityInfo],
        router_cfg: &RouterConfigDto,
    ) -> RouteEditorSnapshot {
        let catalog = build_route_catalog(
            caps,
            &live.keypools,
            &live.provider_models.providers,
            &live.peers,
            &live.detailed_models,
        );
        let legacy_base = is_legacy_router_only(&live.router_config, &live.router_settings)
            .then(|| live.router_settings.clone());
        let active_plugin_id = match resolve_router_engine_availability(
            live.router_status.as_ref(),
            live.local_plugins.as_ref(),
        ) {
            RouterEngineAvailability::Active(id) => Some(id),
            _ => None,
        };
        let describe = active_plugin_id
            .as_deref()
            .and_then(|pid| live.plugin_describe(pid));
        let router_schema = RouterUiSchema::from_describe(active_plugin_id, describe);
        RouteEditorSnapshot {
            router_cfg: router_cfg.clone(),
            legacy_base,
            caps: caps.to_vec(),
            catalog,
            router_schema,
        }
    }

    pub(super) fn is_validating_route(&self) -> bool {
        matches!(
            self.pending_validation.as_ref().map(|p| &p.kind),
            Some(PendingRouterValidationKind::Route { .. })
        )
    }

    pub(super) fn is_validating_alias(&self) -> bool {
        matches!(
            self.pending_validation.as_ref().map(|p| &p.kind),
            Some(PendingRouterValidationKind::Alias { .. })
        )
    }

    pub(super) fn start_plugin_validation(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        plugin_id: String,
        validate_call: Value,
        kind: PendingRouterValidationKind,
    ) {
        let request = if let Some(base) = &snap.legacy_base {
            let next_cfg = match &kind {
                PendingRouterValidationKind::Route { next_cfg, .. }
                | PendingRouterValidationKind::Alias { next_cfg, .. } => next_cfg,
            };
            let next = router_config_to_legacy_settings(base, next_cfg);
            Request::ValidateAndSaveRouterSettings {
                plugin_id,
                validate_call,
                next,
            }
        } else {
            Request::PluginUiAction {
                plugin_id,
                module: "default".into(),
                call: validate_call,
            }
        };
        self.pending_validation = Some(PendingRouterValidation {
            call: PendingHubCall::start(tx, request),
            kind,
        });
    }

    pub(super) fn apply_validation_result(
        &mut self,
        kind: PendingRouterValidationKind,
        res: Result<Response, String>,
        tx: &UnboundedSender<Command>,
    ) {
        match (kind, res) {
            (
                PendingRouterValidationKind::Route {
                    next_cfg,
                    editing_original,
                    fallback_name,
                    legacy_persisted,
                },
                Ok(resp),
            ) => {
                let mut saved_name = fallback_name.clone();
                if !legacy_persisted {
                    let final_cfg = match resp {
                        Response::PluginUiAction(val) => {
                            let norm_name = val
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string);
                            let cfg = apply_validated_route_response(
                                next_cfg,
                                editing_original.as_deref(),
                                &fallback_name,
                                &val,
                            );
                            if let Some(n) = norm_name {
                                saved_name = n;
                            }
                            cfg
                        }
                        _ => next_cfg,
                    };
                    let _ = tx.send(Command::SaveRouterConfig(final_cfg));
                }
                self.selected_item = Some(format!("route::{saved_name}"));
                self.detail_route_key = Some(saved_name.clone());
                self.detail_name_input = saved_name;
                self.detail_error = None;
                self.composer_open = false;
                self.composer_editing_original = None;
                self.composer_custom_efforts_enabled = false;
                self.composer_reasoning_efforts.clear();
                self.composer_error = None;
            }
            (PendingRouterValidationKind::Route { .. }, Err(err)) => {
                if self.composer_open {
                    self.composer_error = Some(err);
                } else {
                    self.detail_error = Some(err);
                }
            }
            (
                PendingRouterValidationKind::Alias {
                    next_cfg,
                    editing_original,
                    fallback_alias,
                    fallback_target,
                    legacy_persisted,
                },
                Ok(resp),
            ) => {
                if !legacy_persisted {
                    let final_cfg = match resp {
                        Response::PluginUiAction(val) => apply_validated_alias_response(
                            next_cfg,
                            editing_original.as_deref(),
                            &fallback_alias,
                            &fallback_target,
                            &val,
                        ),
                        _ => next_cfg,
                    };
                    let _ = tx.send(Command::SaveRouterConfig(final_cfg));
                }
                self.editing_alias_original = None;
                self.alias_error = None;
                self.alias_key_text.clear();
                self.alias_target_text.clear();
                self.route_alias_input.clear();
            }
            (PendingRouterValidationKind::Alias { .. }, Err(err)) => {
                self.alias_error = Some(err);
            }
        }
    }

    pub(super) fn dispatch_save(
        &self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        next_cfg: RouterConfigDto,
    ) {
        if let Some(base) = &snap.legacy_base {
            let val = router_config_to_legacy_settings(base, &next_cfg);
            let _ = tx.send(Command::SaveRouterSettings(val));
        } else {
            let _ = tx.send(Command::SaveRouterConfig(next_cfg));
        }
    }

    pub(super) fn save_alias(&mut self, tx: &UnboundedSender<Command>, snap: &RouteEditorSnapshot) {
        let key = self.alias_key_text.trim().to_string();
        let target = self.alias_target_text.trim().to_string();
        if key.is_empty() || target.is_empty() {
            self.alias_error = Some(format!(
                "请同时填写{}和{}",
                snap.router_schema.alias_key_label, snap.router_schema.alias_target_label
            ));
            return;
        }
        if key == target {
            self.alias_error = Some("模型别名不能与目标名称相同".into());
            return;
        }
        let mut next_cfg = snap.router_cfg.clone();
        let editing_original = self.editing_alias_original.clone();
        if let Some(orig) = &editing_original {
            next_cfg.aliases.remove(orig);
        }
        next_cfg.aliases.insert(key.clone(), target.clone());
        self.alias_error = None;

        if let Some(plugin_id) = snap.router_schema.plugin_id.clone() {
            let validate_call = build_validate_alias_call(
                &key,
                &target,
                &snap.router_cfg.aliases,
                editing_original.as_deref(),
            );
            let legacy_persisted = snap.legacy_base.is_some();
            self.start_plugin_validation(
                tx,
                snap,
                plugin_id,
                validate_call,
                PendingRouterValidationKind::Alias {
                    next_cfg,
                    editing_original,
                    fallback_alias: key,
                    fallback_target: target,
                    legacy_persisted,
                },
            );
        } else {
            self.editing_alias_original = None;
            self.alias_key_text.clear();
            self.alias_target_text.clear();
            self.dispatch_save(tx, snap, next_cfg);
        }
    }

    fn resolve_selection(
        &self,
        custom_routes: &[&RouterRouteDto],
        auto_routes: &[&RouterRouteDto],
        has_standalone_aliases: bool,
    ) -> ResolvedRouteSelection {
        if let Some(sel) = self.selected_item.as_deref() {
            if let Some(name) = sel.strip_prefix("route::")
                && custom_routes.iter().any(|r| r.name == name)
            {
                return ResolvedRouteSelection::CustomRoute(name.to_string());
            }
            if let Some(name) = sel.strip_prefix("auto::")
                && auto_routes.iter().any(|r| r.name == name)
            {
                return ResolvedRouteSelection::AutoRoute(name.to_string());
            }
            if sel == "aliases" && has_standalone_aliases {
                return ResolvedRouteSelection::StandaloneAliases;
            }
        }
        if let Some(first) = custom_routes.first() {
            return ResolvedRouteSelection::CustomRoute(first.name.clone());
        }
        if has_standalone_aliases {
            return ResolvedRouteSelection::StandaloneAliases;
        }
        if let Some(first_auto) = auto_routes.first() {
            return ResolvedRouteSelection::AutoRoute(first_auto.name.clone());
        }
        ResolvedRouteSelection::Empty
    }

    fn render_readonly_candidates_card(
        ui: &mut Ui<'_>,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        p: &Palette,
    ) {
        ui.column()
            .w_fill()
            .rounded(size::CARD_RADIUS)
            .bg(c(p.elevated))
            .border(1.0, c(p.hairline))
            .children(|ui| {
                for (idx, cand) in route.candidates.iter().enumerate() {
                    if idx > 0 {
                        hairline_h(ui, p);
                    }
                    let prov_title = candidate_provider_title(snap, cand);
                    let ctx_window = snap.catalog.candidate_context_window(cand);
                    let cand_efforts = snap.catalog.candidate_reasoning_efforts(cand);
                    ui.row()
                        .w_fill()
                        .px(12.0)
                        .py(9.0)
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row()
                                .min_w(0.0)
                                .items_center()
                                .flex_wrap()
                                .gap(8.0)
                                .children(|ui| {
                                    if idx == 0 {
                                        info_pill(ui, p, "#1");
                                    } else {
                                        subtle_pill(ui, p, format!("#{}", idx + 1));
                                    }
                                    label(ui, type_scale::BODY, p.text_primary, &prov_title)
                                        .font_weight(weight(600));
                                    mono_chip(ui, p, &cand.model);
                                });
                            if ctx_window.is_some() || !cand_efforts.is_empty() {
                                ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
                                    if let Some(ctx) = ctx_window {
                                        subtle_pill(ui, p, format_context_tokens(ctx));
                                    }
                                    if !cand_efforts.is_empty() {
                                        subtle_pill(ui, p, format_efforts_compact(&cand_efforts));
                                    }
                                });
                            }
                        });
                }
            });
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) -> Option<String> {
        if read_only {
            self.composer_open = false;
            self.editing_alias_original = None;
            self.detail_open_provider_picker = None;
            self.detail_open_model_picker = None;
        }
        if let Some(pending) = self.pending_validation.as_mut()
            && let Some(res) = pending.call.poll(ui)
            && let Some(done) = self.pending_validation.take()
        {
            self.apply_validation_result(done.kind, res, tx);
        }

        let (custom_routes, auto_routes) = partition_router_routes(&snap.router_cfg.routes);
        let custom_names: BTreeSet<&str> = custom_routes.iter().map(|r| r.name.as_str()).collect();
        let standalone_alias_count = snap
            .router_cfg
            .aliases
            .values()
            .filter(|t| !custom_names.contains(t.as_str()))
            .count();
        let resolved =
            self.resolve_selection(&custom_routes, &auto_routes, standalone_alias_count > 0);

        let mut set_default: Option<Option<String>> = None;
        let mut promote_route: Option<RouterRouteDto> = None;
        let mut delete_route: Option<String> = None;
        let mut open_new = false;
        let mut next_selection: Option<String> = None;
        let mut copied_route: Option<String> = None;

        ui.row()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .children(|ui| {
                // Left 260px master rail
                let rail_out = self.render_left_rail(
                    ui,
                    p,
                    RouteRailParams {
                        snap,
                        custom_routes: &custom_routes,
                        auto_routes: &auto_routes,
                        standalone_alias_count,
                        resolved: &resolved,
                        read_only,
                    },
                );
                if rail_out.clicked_selection.is_some() {
                    next_selection = rail_out.clicked_selection;
                }
                if rail_out.clicked_new {
                    open_new = true;
                }
                if rail_out.clear_default {
                    set_default = Some(None);
                }
                if rail_out.copied_route.is_some() {
                    copied_route = rail_out.copied_route;
                }

                // Right detail / composer canvas
                ui.column().fill().min_w(0.0).overflow_hidden().children(|ui| {
                    scroll_column(ui).children(|ui| {
                        ui.column()
                            .w_fill()
                            .px(24.0)
                            .py(18.0)
                            .gap(16.0)
                            .children(|ui| {
                                if !read_only && self.composer_open {
                                    self.render_inline_route_composer(ui, p, tx, snap);
                                    return;
                                }

                                match &resolved {
                                    ResolvedRouteSelection::CustomRoute(name) => {
                                        if let Some(route) =
                                            custom_routes.iter().copied().find(|r| &r.name == name)
                                        {
                                            let detail_out = self.render_single_mode_route_detail(
                                                ui, p, tx, snap, route, read_only,
                                            );
                                            if detail_out.set_default.is_some() {
                                                set_default = detail_out.set_default;
                                            }
                                            if detail_out.delete_route.is_some() {
                                                delete_route = detail_out.delete_route;
                                            }
                                            if detail_out.copied_route.is_some() {
                                                if let Some(ref name) = detail_out.copied_route {
                                                    self.copied_route = Some((
                                                        name.clone(),
                                                        Instant::now()
                                                            + Duration::from_millis(1500),
                                                    ));
                                                }
                                                copied_route = detail_out.copied_route;
                                            }
                                        }
                                    }
                                    ResolvedRouteSelection::AutoRoute(name) => {
                                        if let Some(route) =
                                            auto_routes.iter().copied().find(|r| &r.name == name)
                                        {
                                            let is_def = snap.router_cfg.default_route.as_deref()
                                                == Some(route.name.as_str());
                                            ui.row()
                                                .w_fill()
                                                .items_center()
                                                .justify_between()
                                                .flex_wrap()
                                                .gap(10.0)
                                                .children(|ui| {
                                                    ui.row().items_center().gap(8.0).children(
                                                        |ui| {
                                                            mono_text(
                                                                ui,
                                                                p.text_primary,
                                                                &route.name,
                                                            )
                                                            .text_size(18.0)
                                                            .font_weight(weight(600));
                                                            subtle_pill(ui, p, "自动同步");
                                                            if is_def {
                                                                info_pill(ui, p, "默认");
                                                            }
                                                        },
                                                    );
                                                    if !read_only {
                                                        ui.row().items_center().gap(6.0).children(
                                                            |ui| {
                                                                if !is_def
                                                                    && ui
                                                                        .button("设为默认")
                                                                        .ghost()
                                                                        .clicked()
                                                                {
                                                                    set_default = Some(Some(
                                                                        route.name.clone(),
                                                                    ));
                                                                }
                                                                if ui
                                                                    .button("转为自定义线路")
                                                                    .primary()
                                                                    .clicked()
                                                                {
                                                                    promote_route =
                                                                        Some(route.clone());
                                                                }
                                                            },
                                                        );
                                                    }
                                                });

                                            hairline_h(ui, p);
                                            Self::render_readonly_candidates_card(
                                                ui, snap, route, p,
                                            );
                                        }
                                    }
                                    ResolvedRouteSelection::StandaloneAliases => {
                                        self.render_aliases_section(
                                            ui,
                                            p,
                                            tx,
                                            snap,
                                            (&custom_routes, &auto_routes),
                                            read_only,
                                        );
                                    }
                                    ResolvedRouteSelection::Empty => {
                                        empty_state_card(
                                            ui,
                                            p,
                                            IconName::Replace,
                                            "尚未创建自定义线路",
                                            "将多个供应商的模型按顺序编排，当节点限流或超时时自动无感切换至下一供应商。",
                                            |ui| {
                                                if !read_only
                                                    && ui
                                                        .button("+ 新建路由线路")
                                                        .primary()
                                                        .clicked()
                                                {
                                                    open_new = true;
                                                }
                                            },
                                        );
                                    }
                                }
                            });
                    });
                });
            });

        if let Some(sel) = next_selection {
            self.selected_item = Some(sel);
            self.composer_open = false;
            self.alias_error = None;
        }
        if !read_only {
            if open_new {
                self.open_new_composer(snap);
            }
            if let Some(def_opt) = set_default {
                let mut next = snap.router_cfg.clone();
                next.default_route = def_opt;
                self.dispatch_save(tx, snap, next);
            }
            if let Some(mut route) = promote_route {
                let promoted_name = route.name.clone();
                route.auto_discovered = false;
                self.selected_item = Some(format!("route::{promoted_name}"));
                self.commit_instant_route_update(tx, snap, &promoted_name, route);
            }
            if let Some(name) = delete_route {
                let mut next = snap.router_cfg.clone();
                next.routes.retain(|r| r.name != name);
                if next.default_route.as_deref() == Some(name.as_str()) {
                    next.default_route = None;
                }
                if self.selected_item.as_deref() == Some(&format!("route::{name}")) {
                    self.selected_item = None;
                }
                self.dispatch_save(tx, snap, next);
            }
        }
        copied_route
    }
}
