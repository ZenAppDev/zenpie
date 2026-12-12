//! Tab 1 (`自动备用路线`) inside `PageId::Routing` (`路由与转发`):
//! - Default model bar with inline searchable paginated picker
//! - Custom backup routes + inline expandable `surface_container_low` route composer (`route_composer.rs`)
//! - Inline 2-input `+ 添加别名` model alias table (`route_aliases.rs`, `200px` aligned key column)
//! - Folded auto-synced routes (`已自动同步的模型路线 (N)`) with inline search & 1-click promote

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderCapabilityInfo, RouterConfigDto, RouterRouteDto};

use super::route_catalog::{
    RouteCatalog, build_route_catalog, is_legacy_router_only, partition_router_routes,
    resolve_provider_display_name, router_config_to_legacy_settings,
};
use super::route_composer::CandidateDraftRow;
use crate::hub::Request;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_text, pointer_on_hover, section_heading,
    state_layer_hover, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::PendingHubCall;
use crate::ui::state::LiveMatrix;

pub(super) const PAGE_SIZE: usize = 8;

#[derive(Clone, PartialEq)]
pub(super) struct RouteEditorSnapshot {
    pub(super) router_cfg: RouterConfigDto,
    pub(super) legacy_base: Option<Value>,
    pub(super) caps: Vec<ProviderCapabilityInfo>,
    pub(super) catalog: RouteCatalog,
}

/// Persistent immediate-mode state for Tab 1 (`自动备用路线`).
#[derive(Debug)]
pub(super) struct RouteEditorState {
    // Default model inline picker
    default_picker_open: bool,
    default_query: String,
    default_page: usize,
    // Inline route composer (`route_composer.rs`)
    pub(super) composer_open: bool,
    pub(super) composer_editing_original: Option<String>,
    pub(super) composer_name_text: String,
    pub(super) composer_strategy: String,
    pub(super) composer_cross_zone: bool,
    pub(super) composer_decision: Option<Value>,
    pub(super) composer_candidates: Vec<CandidateDraftRow>,
    pub(super) composer_open_provider_picker: Option<usize>,
    pub(super) composer_open_model_picker: Option<usize>,
    pub(super) composer_model_filter: String,
    pub(super) composer_error: Option<String>,
    // Inline 2-input model alias editor (`route_aliases.rs`)
    pub(super) editing_alias_original: Option<String>,
    pub(super) alias_key_text: String,
    pub(super) alias_target_text: String,
    pub(super) alias_error: Option<String>,
    // Folded auto-routes disclosure
    pub(super) show_auto_routes: bool,
    pub(super) auto_query: String,
    pub(super) auto_page: usize,
    // Pending legacy save call feedback
    pending_legacy_save: Option<PendingHubCall>,
}

impl Default for RouteEditorState {
    fn default() -> Self {
        Self {
            default_picker_open: false,
            default_query: String::new(),
            default_page: 0,
            composer_open: false,
            composer_editing_original: None,
            composer_name_text: String::new(),
            composer_strategy: "failover".into(),
            composer_cross_zone: false,
            composer_decision: None,
            composer_candidates: Vec::new(),
            composer_open_provider_picker: None,
            composer_open_model_picker: None,
            composer_model_filter: String::new(),
            composer_error: None,
            editing_alias_original: None,
            alias_key_text: String::new(),
            alias_target_text: String::new(),
            alias_error: None,
            show_auto_routes: false,
            auto_query: String::new(),
            auto_page: 0,
            pending_legacy_save: None,
        }
    }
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
        );
        let legacy_base = is_legacy_router_only(&live.router_config, &live.router_settings)
            .then(|| live.router_settings.clone());
        RouteEditorSnapshot {
            router_cfg: router_cfg.clone(),
            legacy_base,
            caps: caps.to_vec(),
            catalog,
        }
    }

    pub(super) fn dispatch_save_with_feedback(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        next_cfg: RouterConfigDto,
    ) {
        if let Some(base) = &snap.legacy_base {
            let val = router_config_to_legacy_settings(base, &next_cfg);
            self.pending_legacy_save =
                Some(PendingHubCall::start(tx, Request::SaveRouterSettings(val)));
        } else {
            let _ = tx.send(Command::SaveRouterConfig(next_cfg));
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
            self.alias_error = Some("请同时填写简称和目标模型名称".into());
            return;
        }
        if key == target {
            self.alias_error = Some("模型简称不能与目标名称相同".into());
            return;
        }
        let mut next_cfg = snap.router_cfg.clone();
        if let Some(orig) = self.editing_alias_original.take() {
            next_cfg.aliases.remove(&orig);
        }
        next_cfg.aliases.insert(key, target);
        self.alias_error = None;
        self.alias_key_text.clear();
        self.alias_target_text.clear();
        self.dispatch_save_with_feedback(tx, snap, next_cfg);
    }

    pub(super) fn render_candidate_chain(
        ui: &mut Ui<'_>,
        snap: &RouteEditorSnapshot,
        route: &RouterRouteDto,
        p: &Palette,
    ) {
        ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
            for (c_idx, cand) in route.candidates.iter().enumerate() {
                if c_idx > 0 {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        if route.strategy == "round_robin" {
                            "·"
                        } else {
                            "→"
                        },
                    );
                }
                let is_peer = cand.target.as_deref() == Some("peer")
                    || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                let prov_name = if is_peer {
                    let pid = cand.peer_id.as_deref().unwrap_or("远程服务器");
                    let pname = snap
                        .catalog
                        .peers
                        .iter()
                        .find(|pr| pr.id == pid)
                        .map(|pr| pr.name.as_str())
                        .unwrap_or(pid);
                    format!("远程服务器:{pname}")
                } else {
                    resolve_provider_display_name(
                        &snap.caps,
                        cand.plugin.as_deref(),
                        cand.provider.as_deref(),
                    )
                };
                ui.row()
                    .px(8.0)
                    .py(2.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .bg(c(p.surface_container_high))
                    .items_center()
                    .gap(5.0)
                    .children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, &prov_name);
                        mono_text(ui, p.text_primary, &cand.model);
                    });
            }
        });
    }

    fn render_default_model_bar(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let (custom_routes, auto_routes) = partition_router_routes(&snap.router_cfg.routes);
        let total_routes = snap.router_cfg.routes.len();
        let current_def = snap.router_cfg.default_route.clone();
        let mut next_default: Option<Option<String>> = None;
        if read_only {
            self.default_picker_open = false;
        }

        tonal_section(ui, p)
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "默认模型")
                                .font_weight(weight(600));
                            match &current_def {
                                Some(name) => {
                                    mono_text(ui, p.accent_text(), name).font_weight(weight(600));
                                }
                                None => {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_tertiary,
                                        "未指定（按 AI 工具请求的模型名直连）",
                                    );
                                }
                            }
                        });

                        ui.row().items_center().gap(6.0).children(|ui| {
                            if read_only {
                                subtle_pill(ui, p, "需启用智能路由后修改");
                            } else {
                                if total_routes > 0
                                    && ui
                                        .button(if self.default_picker_open {
                                            "收起选择器".to_string()
                                        } else {
                                            format!("切换默认模型（{total_routes}）")
                                        })
                                        .outline()
                                        .small()
                                        .clicked()
                                {
                                    self.default_picker_open = !self.default_picker_open;
                                }
                                if current_def.is_some()
                                    && ui.button("清除默认").ghost().small().clicked()
                                {
                                    next_default = Some(None);
                                }
                            }
                        });
                    });

                if self.default_picker_open && total_routes > 0 {
                    hairline_h(ui, p);
                    ui.column().w_fill().gap(8.0).children(|ui| {
                        let s_resp = ui
                            .text_input(&mut self.default_query)
                            .placeholder("搜索路线或模型名…")
                            .icon(IconName::Search)
                            .clearable()
                            .small()
                            .w_fill();
                        if s_resp.changed() {
                            self.default_page = 0;
                        }

                        let q = self.default_query.trim().to_ascii_lowercase();
                        let all_ordered: Vec<(&RouterRouteDto, bool)> = custom_routes
                            .into_iter()
                            .map(|r| (r, false))
                            .chain(auto_routes.into_iter().map(|r| (r, true)))
                            .filter(|(r, _)| {
                                q.is_empty() || r.name.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let total_hits = all_ordered.len();
                        let total_pages = total_hits.div_ceil(PAGE_SIZE).max(1);
                        let cur_page = self.default_page.min(total_pages - 1);
                        let slice = &all_ordered
                            [cur_page * PAGE_SIZE..((cur_page + 1) * PAGE_SIZE).min(total_hits)];

                        ui.column()
                            .w_fill()
                            .p(4.0)
                            .gap(2.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_high))
                            .children(|ui| {
                                for (r, is_auto) in slice.iter().copied() {
                                    let is_def = current_def.as_deref() == Some(r.name.as_str());
                                    ui.key(&r.name, |ui| {
                                        let (_, resp) = ui
                                            .row()
                                            .w_fill()
                                            .px(10.0)
                                            .py(6.0)
                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                            .when(is_def, |d| d.bg(c(p.primary_container)))
                                            .when(!is_def, |d| d.hover(|h| h.bg(hover_bg)))
                                            .items_center()
                                            .justify_between()
                                            .children_with_response(|ui| {
                                                ui.row().items_center().gap(8.0).children(|ui| {
                                                    mono_text(
                                                        ui,
                                                        if is_def {
                                                            p.on_primary_container
                                                        } else {
                                                            p.text_primary
                                                        },
                                                        &r.name,
                                                    );
                                                    subtle_pill(
                                                        ui,
                                                        p,
                                                        if is_auto {
                                                            "自动同步"
                                                        } else {
                                                            "备用路线"
                                                        },
                                                    );
                                                });
                                            });
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() {
                                            next_default = Some(Some(r.name.clone()));
                                            self.default_picker_open = false;
                                        }
                                    });
                                }
                            });

                        if total_pages > 1 {
                            let prev = cur_page.saturating_sub(1);
                            let next_p = (cur_page + 1).min(total_pages - 1);
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!(
                                            "第 {} / {total_pages} 页（共 {total_hits} 项）",
                                            cur_page + 1
                                        ),
                                    );
                                    ui.row().gap(4.0).children(|ui| {
                                        if ui
                                            .button("上一页")
                                            .ghost()
                                            .small()
                                            .disabled(cur_page == 0)
                                            .clicked()
                                        {
                                            self.default_page = prev;
                                        }
                                        if ui
                                            .button("下一页")
                                            .ghost()
                                            .small()
                                            .disabled(cur_page + 1 >= total_pages)
                                            .clicked()
                                        {
                                            self.default_page = next_p;
                                        }
                                    });
                                });
                        }
                    });
                }
            });

        if let Some(def_opt) = next_default {
            let mut next = snap.router_cfg.clone();
            next.default_route = def_opt;
            self.dispatch_save(tx, snap, next);
        }
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) {
        if read_only {
            self.default_picker_open = false;
            self.composer_open = false;
            self.editing_alias_original = None;
        }
        if let Some(call) = self.pending_legacy_save.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_legacy_save = None;
            if let Err(err) = res {
                self.composer_error = Some(err);
            }
        }

        let hover_bg = state_layer_hover(p, false);
        let (custom_routes, auto_routes) = partition_router_routes(&snap.router_cfg.routes);

        let mut set_default: Option<String> = None;
        let mut edit_route: Option<RouterRouteDto> = None;
        let mut delete_route: Option<String> = None;
        let mut toggle_new_composer = false;

        ui.column().w_fill().gap(16.0).children(|ui| {
            // 1. Default model bar
            self.render_default_model_bar(ui, p, tx, snap, read_only);

            // 2. Custom backup routes + inline composer
            ui.column().w_fill().gap(10.0).children(|ui| {
                section_heading(
                    ui,
                    p,
                    IconName::Replace,
                    format!("自定义自动备用路线（{}）", custom_routes.len()),
                    |ui| {
                        if read_only {
                            subtle_pill(ui, p, "只读锁定");
                        } else {
                            let lbl =
                                if self.composer_open && self.composer_editing_original.is_none() {
                                    "收起新建"
                                } else {
                                    "+ 新建路线"
                                };
                            if ui.button(lbl).primary().small().clicked() {
                                toggle_new_composer = true;
                            }
                        }
                    },
                );

                if !read_only && self.composer_open {
                    self.render_inline_route_composer(ui, p, tx, snap);
                }

                if custom_routes.is_empty() && (!self.composer_open || read_only) {
                    tonal_section(ui, p).p(16.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            if read_only {
                                "尚未创建自定义备用路线。安装并启用智能路由核心组件后即可新建主备切换路线。"
                            } else {
                                "尚未创建自定义备用路线。点击右上角「+ 新建路线」可将多个供应商的模型排成主备顺序，主供应商限流或超时时自动无缝切换。"
                            },
                        );
                    });
                } else if !custom_routes.is_empty() {
                    tonal_section(ui, p).children(|ui| {
                        for (idx, route) in custom_routes.iter().copied().enumerate() {
                            if idx > 0 {
                                hairline_h(ui, p);
                            }
                            let is_def = snap.router_cfg.default_route.as_deref()
                                == Some(route.name.as_str());
                            let strat_label = if route.strategy == "round_robin" {
                                "按权重分配"
                            } else {
                                "顺次备用"
                            };
                            ui.key(&route.name, |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(16.0)
                                    .py(12.0)
                                    .hover(|h| h.bg(hover_bg))
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(6.0).children(|ui| {
                                            ui.row()
                                                .items_center()
                                                .flex_wrap()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    mono_text(ui, p.text_primary, &route.name)
                                                        .font_weight(weight(600));
                                                    if is_def {
                                                        info_pill(ui, p, "默认");
                                                    }
                                                    subtle_pill(ui, p, strat_label);
                                                    if route.allow_cross_zone_fallback {
                                                        subtle_pill(ui, p, "远程服务器备用");
                                                    }
                                                });
                                            Self::render_candidate_chain(ui, snap, route, p);
                                        });

                                        if !read_only {
                                            ui.row().items_center().gap(4.0).children(|ui| {
                                                if !is_def
                                                    && ui
                                                        .button("设为默认")
                                                        .ghost()
                                                        .small()
                                                        .clicked()
                                                {
                                                    set_default = Some(route.name.clone());
                                                }
                                                if ui.button("编辑").outline().small().clicked() {
                                                    edit_route = Some(route.clone());
                                                }
                                                if ui
                                                    .button("删除")
                                                    .danger()
                                                    .ghost()
                                                    .small()
                                                    .clicked()
                                                {
                                                    delete_route = Some(route.name.clone());
                                                }
                                            });
                                        }
                                    });
                            });
                        }
                    });
                }
            });

            // 3. Inline 2-input `+ 添加别名` table (`200px` key column)
            self.render_aliases_section(ui, p, tx, snap, (&custom_routes, &auto_routes), read_only);

            // 4. Folded auto-synced routes
            if !auto_routes.is_empty() {
                self.render_auto_routes_disclosure(ui, p, tx, snap, auto_routes, read_only);
            }
        });

        if !read_only {
            if toggle_new_composer {
                if self.composer_open && self.composer_editing_original.is_none() {
                    self.composer_open = false;
                } else {
                    self.open_new_composer(snap);
                }
            }
            if let Some(name) = set_default {
                let mut next = snap.router_cfg.clone();
                next.default_route = Some(name);
                self.dispatch_save(tx, snap, next);
            }
            if let Some(route) = edit_route {
                self.open_edit_composer(snap, route, false);
            }
            if let Some(name) = delete_route {
                let mut next = snap.router_cfg.clone();
                next.routes.retain(|r| r.name != name);
                if next.default_route.as_deref() == Some(name.as_str()) {
                    next.default_route = None;
                }
                self.dispatch_save(tx, snap, next);
            }
        }
    }
}
