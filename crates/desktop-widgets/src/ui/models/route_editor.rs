use super::route_catalog::{
    DirectModelEntry, ProviderNameEntry, RouteCatalog, build_direct_models, build_route_catalog,
    is_legacy_router_only, partition_router_routes, router_config_to_legacy_settings,
};
use super::route_detail::short_strategy_label;
use super::route_rail::COPIED_BADGE_DURATION;
use super::route_schema::{
    RouterUiSchema, apply_validated_alias_response, apply_validated_route_response,
    build_validate_alias_call,
};
use super::routing::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, empty_state_card, filter_chip, info_pill, label, modal_header_bar, modal_window_sized,
    mono_text, padded_page, page_header_bar, pointer_on_hover, scroll_column, state_layer_hover,
    subtle_pill, surface_card, weight,
};
use crate::ui::key_sheet::PendingHubCall;
use crate::ui::motion::modal_progress;
use crate::ui::state::LiveMatrix;
use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderCapabilityInfo, RouterCandidateDto, RouterConfigDto, RouterRouteDto};

#[derive(Clone, PartialEq)]
pub struct RouteEditorSnapshot {
    pub router_cfg: RouterConfigDto,
    pub legacy_base: Option<Value>,
    pub caps: Vec<ProviderNameEntry>,
    pub catalog: RouteCatalog,
    pub direct_models: Vec<DirectModelEntry>,
    pub router_schema: RouterUiSchema,
    pub plugin_icons: BTreeMap<String, String>,
}

impl RouteEditorSnapshot {
    pub fn plugin_icon_svg(&self, plugin_id: &str) -> Option<&str> {
        self.plugin_icons.get(plugin_id).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub enum PendingRouterValidationKind {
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
pub struct PendingRouterValidation {
    pub call: PendingHubCall,
    pub kind: PendingRouterValidationKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedRouteSelection {
    CustomRoute(String),
    DirectModels,
    StandaloneAliases,
    Empty,
}

#[derive(Debug, Default)]
pub struct RouteEditorState {
    pub selected_item: Option<String>,
    pub active_tab: usize,
    pub detail_modal_open: bool,
    pub rail_search_query: String,
    pub copied_route: Option<(String, Instant)>,

    pub direct_search_query: String,
    pub selected_direct_model: Option<String>,
    pub direct_select_mode: bool,
    pub direct_selected_ids: Vec<String>,

    pub detail_route_key: Option<String>,
    pub detail_name_input: String,
    pub detail_name_was_focused: bool,
    pub detail_context_input: String,
    pub detail_context_was_focused: bool,
    pub detail_display_name_input: String,
    pub detail_display_name_was_focused: bool,
    pub detail_error: Option<String>,
    pub detail_open_provider_picker: Option<usize>,
    pub detail_open_model_picker: Option<usize>,
    pub detail_model_filter: String,
    pub detail_custom_efforts_picking: bool,

    pub composer_open: bool,
    pub composer_editing_original: Option<String>,
    pub composer_enabled: bool,
    pub composer_name_input: String,
    pub composer_display_name_input: String,
    pub composer_aliases: Vec<String>,
    pub composer_alias_input: String,
    pub composer_strategy: String,
    pub composer_max_context_tokens: Option<u64>,
    pub composer_context_input: String,
    pub composer_context_was_focused: bool,
    pub composer_decision: Option<Value>,
    pub composer_custom_efforts_enabled: bool,
    pub composer_reasoning_efforts: Vec<String>,
    pub composer_candidates: Vec<RouterCandidateDto>,
    pub composer_open_provider_picker: Option<usize>,
    pub composer_open_model_picker: Option<usize>,
    pub composer_model_filter: String,
    pub composer_error: Option<String>,

    pub route_alias_input: String,
    pub editing_alias_original: Option<String>,
    pub alias_key_text: String,
    pub alias_target_text: String,
    pub alias_error: Option<String>,

    pub pending_validation: Option<PendingRouterValidation>,
}

impl RouteEditorState {
    pub fn build_snapshot(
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
        let direct_models = build_direct_models(&catalog);
        let router_schema = RouterUiSchema::from_describe(active_plugin_id, describe);
        let mut plugin_icons = BTreeMap::new();
        for cap in caps {
            if !plugin_icons.contains_key(&cap.plugin_id)
                && let Some(svg) = live.plugin_icon_svg(&cap.plugin_id)
            {
                plugin_icons.insert(cap.plugin_id.clone(), svg.to_string());
            }
        }
        for route in &router_cfg.routes {
            for cand in &route.candidates {
                if let Some(pid) = cand.plugin.as_deref()
                    && !plugin_icons.contains_key(pid)
                    && let Some(svg) = live.plugin_icon_svg(pid)
                {
                    plugin_icons.insert(pid.to_string(), svg.to_string());
                }
            }
        }
        RouteEditorSnapshot {
            router_cfg: router_cfg.clone(),
            legacy_base,
            caps: caps
                .iter()
                .map(|c| ProviderNameEntry {
                    plugin_id: c.plugin_id.clone(),
                    provider_id: c.provider_id.clone(),
                    name: c.name.clone(),
                })
                .collect(),
            catalog,
            direct_models,
            router_schema,
            plugin_icons,
        }
    }

    pub fn is_validating_route(&self) -> bool {
        matches!(
            self.pending_validation.as_ref().map(|p| &p.kind),
            Some(PendingRouterValidationKind::Route { .. })
        )
    }

    pub fn is_validating_alias(&self) -> bool {
        matches!(
            self.pending_validation.as_ref().map(|p| &p.kind),
            Some(PendingRouterValidationKind::Alias { .. })
        )
    }

    pub fn start_plugin_validation(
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

    pub fn apply_validation_result(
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
                self.reset_composer_state();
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

    pub fn dispatch_save(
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

    pub fn save_alias(&mut self, tx: &UnboundedSender<Command>, snap: &RouteEditorSnapshot) {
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

    pub fn resolve_selection(
        &self,
        custom_routes: &[&RouterRouteDto],
        has_direct_models: bool,
        has_standalone_aliases: bool,
    ) -> ResolvedRouteSelection {
        if let Some(sel) = self.selected_item.as_deref() {
            if let Some(name) = sel.strip_prefix("route::")
                && custom_routes.iter().any(|r| r.name == name)
            {
                return ResolvedRouteSelection::CustomRoute(name.to_string());
            }
            if sel == "direct" {
                return ResolvedRouteSelection::DirectModels;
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
        if has_direct_models {
            return ResolvedRouteSelection::DirectModels;
        }
        ResolvedRouteSelection::Empty
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) -> Option<String> {
        if read_only {
            self.composer_open = false;
            self.direct_select_mode = false;
            self.direct_selected_ids.clear();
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

        let now = Instant::now();
        if let Some((_, until)) = &self.copied_route {
            if now >= *until {
                self.copied_route = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }

        let (custom_routes, _) = partition_router_routes(&snap.router_cfg.routes);
        let custom_names: BTreeSet<&str> = custom_routes.iter().map(|r| r.name.as_str()).collect();
        let standalone_alias_count = snap
            .router_cfg
            .aliases
            .values()
            .filter(|t| !custom_names.contains(t.as_str()))
            .count();
        let resolved = self.resolve_selection(
            &custom_routes,
            !snap.direct_models.is_empty(),
            standalone_alias_count > 0,
        );

        let direct_model_total_count = snap.direct_models.len();
        let direct_model_enabled_count = snap
            .direct_models
            .iter()
            .filter(|m| !snap.router_cfg.is_direct_model_disabled(&m.id))
            .count();

        let q = self.rail_search_query.trim().to_ascii_lowercase();
        let searching = !q.is_empty();
        let filtered_custom: Vec<&RouterRouteDto> = custom_routes
            .iter()
            .copied()
            .filter(|r| {
                if q.is_empty() {
                    return true;
                }
                let name_hit = r.name.to_ascii_lowercase().contains(&q);
                let model_hit = r
                    .candidates
                    .iter()
                    .any(|cand| cand.model.to_ascii_lowercase().contains(&q));
                let alias_hit = snap
                    .router_cfg
                    .aliases
                    .iter()
                    .any(|(k, v)| v == &r.name && k.to_ascii_lowercase().contains(&q));
                name_hit || model_hit || alias_hit
            })
            .collect();

        if self.active_tab == 2 && standalone_alias_count == 0 {
            self.active_tab = 0;
        }

        let mut set_default: Option<Option<String>> = None;
        let mut toggle_direct_enabled: Option<(String, bool)> = None;
        let mut copy_direct_to_custom: Option<DirectModelEntry> = None;
        let mut create_route_from_selected: Option<Vec<DirectModelEntry>> = None;
        let mut delete_route: Option<String> = None;
        let mut open_new = false;
        let mut open_route_name: Option<String> = None;
        let mut copied_route: Option<String> = None;
        let mut close_modal = false;

        let hover_bg = state_layer_hover(p, false);
        let cols = if ui.window_size().0 >= 1220.0 { 3 } else { 2 };
        let show_composer = !read_only && self.composer_open;
        let show_detail = !show_composer
            && self.detail_modal_open
            && matches!(resolved, ResolvedRouteSelection::CustomRoute(_));
        let has_picker_open = self.composer_open_provider_picker.is_some()
            || self.composer_open_model_picker.is_some()
            || self.detail_open_provider_picker.is_some()
            || self.detail_open_model_picker.is_some();

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .show(|ui| {
                padded_page(ui).gap(14.0).show(|ui| {
                    page_header_bar(
                        ui,
                        p,
                        "路由与转发",
                        Some("编排多节点自定义路由、查看直连模型并管理模型别名"),
                        |ui| {
                            if let Some(def_name) = &snap.router_cfg.default_route {
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    info_pill(ui, p, format!("默认：{def_name}"));
                                    if !read_only && ui.button("清除").ghost().clicked() {
                                        set_default = Some(None);
                                    }
                                });
                            }
                            if !read_only && ui.button("+ 新建路由").primary().clicked() {
                                open_new = true;
                            }
                        },
                    );

                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .show(|ui| {
                            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                if filter_chip(
                                    ui,
                                    p,
                                    format!("自定义路由 ({})", custom_routes.len()),
                                    self.active_tab == 0,
                                )
                                .clicked()
                                {
                                    self.active_tab = 0;
                                    self.direct_select_mode = false;
                                    self.direct_selected_ids.clear();
                                }
                                if filter_chip(
                                    ui,
                                    p,
                                    format!(
                                        "直连模型 ({direct_model_enabled_count}/{direct_model_total_count})"
                                    ),
                                    self.active_tab == 1,
                                )
                                .clicked()
                                {
                                    self.active_tab = 1;
                                    self.alias_error = None;
                                }
                                if standalone_alias_count > 0
                                    && filter_chip(
                                        ui,
                                        p,
                                        format!("独立模型别名 ({standalone_alias_count})"),
                                        self.active_tab == 2,
                                    )
                                    .clicked()
                                {
                                    self.active_tab = 2;
                                    self.direct_select_mode = false;
                                    self.direct_selected_ids.clear();
                                }
                            });

                            if self.active_tab == 0 {
                                ui.row().w(280.0).show(|ui| {
                                    ui.text_input(&mut self.rail_search_query)
                                        .placeholder("搜索路由或模型…")
                                        .icon(IconName::Search)
                                        .clearable()
                                        .w_fill();
                                });
                            }
                        });

                    scroll_column(ui).gap(14.0).pb(24.0).show(|ui| {
                        match self.active_tab {
                            1 => {
                                let direct_out =
                                    self.render_direct_models_page(ui, p, snap, read_only);
                                if direct_out.toggle_enabled.is_some() {
                                    toggle_direct_enabled = direct_out.toggle_enabled;
                                }
                                if direct_out.set_default.is_some() {
                                    set_default = direct_out.set_default;
                                }
                                if direct_out.copy_to_custom.is_some() {
                                    copy_direct_to_custom = direct_out.copy_to_custom;
                                }
                                if direct_out.create_route_from_selected.is_some() {
                                    create_route_from_selected =
                                        direct_out.create_route_from_selected;
                                }
                                if let Some(ref id) = direct_out.copied_id {
                                    ui.copy_text(id);
                                    self.copied_route =
                                        Some((id.clone(), Instant::now() + COPIED_BADGE_DURATION));
                                    copied_route = Some(id.clone());
                                }
                            }
                            2 => {
                                self.render_aliases_section(
                                    ui,
                                    p,
                                    tx,
                                    snap,
                                    (&custom_routes, &snap.direct_models),
                                    read_only,
                                );
                            }
                            _ => {
                                if filtered_custom.is_empty() {
                                    empty_state_card(
                                        ui,
                                        p,
                                        IconName::Replace,
                                        if searching {
                                            "没有找到匹配的自定义路由"
                                        } else {
                                            "尚未创建自定义路由"
                                        },
                                        if searching {
                                            "请尝试更换关键词或清空搜索条件。"
                                        } else {
                                            "将多个供应商的模型按顺序编排，当节点限流或超时时自动无感切换至下一供应商。"
                                        },
                                        |ui| {
                                            if !read_only
                                                && !searching
                                                && ui.button("+ 新建路由").primary().clicked()
                                            {
                                                open_new = true;
                                            }
                                        },
                                    );
                                } else {
                                    ui.grid_cols(cols)
                                        .w_fill()
                                        .gap(12.0)
                                        .items_stretch()
                                        .show(|ui| {
                                            for route in &filtered_custom {
                                                let is_def =
                                                    snap.router_cfg.default_route.as_deref()
                                                        == Some(route.name.as_str());
                                                let alias_cnt = snap
                                                    .router_cfg
                                                    .aliases
                                                    .values()
                                                    .filter(|v| v.as_str() == route.name.as_str())
                                                    .count();
                                                let raw_strat =
                                                    snap.router_schema.strategy_label(&route.strategy);
                                                let strat =
                                                    short_strategy_label(&route.strategy, &raw_strat);
                                                let title_fg = if !route.enabled {
                                                    p.text_tertiary
                                                } else {
                                                    p.text_primary
                                                };
                                                let sub_line = if alias_cnt > 0 {
                                                    format!(
                                                        "{} 个节点 · {strat} · {alias_cnt} 别名",
                                                        route.candidates.len()
                                                    )
                                                } else {
                                                    format!(
                                                        "{} 个节点 · {strat}",
                                                        route.candidates.len()
                                                    )
                                                };
                                                let route_key = format!("route::{}", route.name);
                                                ui.key(&route_key, |ui| {
                                                    let (_, resp) = surface_card(ui, p)
                                                        .p(16.0)
                                                        .gap(8.0)
                                                        .hover(|h| h.bg(hover_bg))
                                                        .show_with_response(|ui| {
                                                            ui.row()
                                                                .w_fill()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap(8.0)
                                                                .show(|ui| {
                                                                    mono_text(
                                                                        ui,
                                                                        title_fg,
                                                                        &route.name,
                                                                    )
                                                                    .text_size(type_scale::BODY.0)
                                                                    .font_weight(weight(600))
                                                                    .truncate();
                                                                    ui.row()
                                                                        .items_center()
                                                                        .gap(4.0)
                                                                        .show(|ui| {
                                                                            if is_def {
                                                                                info_pill(
                                                                                    ui, p, "默认",
                                                                                );
                                                                            }
                                                                            if !route.enabled {
                                                                                subtle_pill(
                                                                                    ui, p, "已停用",
                                                                                );
                                                                            }
                                                                        });
                                                                });
                                                            if let Some(dn) = route
                                                                .display_name
                                                                .as_deref()
                                                                .map(str::trim)
                                                                .filter(|s| !s.is_empty())
                                                            {
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.text_secondary,
                                                                    dn,
                                                                )
                                                                .truncate();
                                                            }
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                p.text_secondary,
                                                                &sub_line,
                                                            )
                                                            .tabular_nums(true)
                                                            .truncate();
                                                        });
                                                    pointer_on_hover(ui, &resp);
                                                    if resp.clicked() {
                                                        open_route_name = Some(route.name.clone());
                                                    }
                                                });
                                            }
                                        });
                                }
                            }
                        }
                    });
                });

                if show_composer || show_detail {
                    let progress = modal_progress(ui, "route-editor-modal", true, false);
                    let modal_title = if show_composer {
                        if self.composer_editing_original.is_some() {
                            "编辑自定义路由"
                        } else {
                            "新建自定义路由"
                        }
                    } else {
                        "自定义路由详情"
                    };
                    let modal = modal_window_sized(
                        ui,
                        p,
                        780.0,
                        700.0,
                        progress,
                        !has_picker_open,
                        |ui| {
                            ui.column().fill().show(|ui| {
                                if modal_header_bar(ui, p, modal_title, None).clicked() {
                                    close_modal = true;
                                }
                                scroll_column(ui).show(|ui| {
                                    ui.column()
                                        .w_fill()
                                        .px(24.0)
                                        .py(18.0)
                                        .gap(16.0)
                                        .show(|ui| {
                                            if show_composer {
                                                self.render_inline_route_composer(ui, p, tx, snap);
                                            } else if let ResolvedRouteSelection::CustomRoute(
                                                name,
                                            ) = &resolved
                                                && let Some(route) =
                                                    custom_routes.iter().copied().find(|r| &r.name == name)
                                            {
                                                let detail_out = self
                                                    .render_single_mode_route_detail(
                                                        ui, p, tx, snap, route, read_only,
                                                    );
                                                if detail_out.set_default.is_some() {
                                                    set_default = detail_out.set_default;
                                                }
                                                if detail_out.delete_route.is_some() {
                                                    delete_route = detail_out.delete_route;
                                                }
                                                if detail_out.copied_route.is_some() {
                                                    if let Some(ref name) = detail_out.copied_route
                                                    {
                                                        self.copied_route = Some((
                                                            name.clone(),
                                                            Instant::now() + COPIED_BADGE_DURATION,
                                                        ));
                                                    }
                                                    copied_route = detail_out.copied_route;
                                                }
                                            }
                                        });
                                });
                            });
                        },
                    );
                    if modal.should_close() && !has_picker_open {
                        close_modal = true;
                    }
                }
            });

        if close_modal {
            self.composer_open = false;
            self.detail_modal_open = false;
            self.composer_open_provider_picker = None;
            self.composer_open_model_picker = None;
            self.detail_open_provider_picker = None;
            self.detail_open_model_picker = None;
        }
        if let Some(name) = open_route_name {
            self.selected_item = Some(format!("route::{name}"));
            self.composer_open = false;
            self.detail_modal_open = true;
            self.alias_error = None;
        }
        if !read_only {
            if open_new {
                self.direct_select_mode = false;
                self.direct_selected_ids.clear();
                self.detail_modal_open = false;
                self.open_new_composer(snap);
            }
            if let Some((direct_id, enabled)) = toggle_direct_enabled {
                let mut next = snap.router_cfg.clone();
                if enabled {
                    next.disabled_direct_models.remove(&direct_id);
                } else {
                    next.disabled_direct_models.insert(direct_id);
                }
                self.dispatch_save(tx, snap, next);
            }
            if let Some(def_opt) = set_default {
                let mut next = snap.router_cfg.clone();
                next.default_route = def_opt;
                self.dispatch_save(tx, snap, next);
            }
            if let Some(direct) = copy_direct_to_custom {
                self.open_composer_from_direct_model(snap, &direct);
            }
            if let Some(selected) = create_route_from_selected {
                self.open_composer_from_direct_models(snap, &selected);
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
                self.detail_modal_open = false;
                self.dispatch_save(tx, snap, next);
            }
        }
        copied_route
    }
}
