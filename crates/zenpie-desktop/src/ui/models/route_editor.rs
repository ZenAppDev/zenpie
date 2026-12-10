//! Tab 1 (`自动备用路线`) inside `PageId::Routing` (`路由与转发`):
//! - Default model bar with inline searchable picker
//! - Custom backup routes + inline expandable `surface_container_low` route composer (`route_composer.rs`)
//! - Inline 2-input `+ 添加别名` model alias table
//! - Folded auto-synced routes (`已自动同步的模型路线 (N)`) with inline search & 1-click promote

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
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
use crate::ui::ShellView;
use crate::ui::components::{
    c, info_pill, mono, section_heading, subtle_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::send_hub_request;
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

pub(super) const PAGE_SIZE: usize = 8;

#[derive(Clone, PartialEq)]
pub(super) struct RouteEditorSnapshot {
    pub(super) router_cfg: RouterConfigDto,
    pub(super) legacy_base: Option<Value>,
    pub(super) caps: Vec<ProviderCapabilityInfo>,
    pub(super) catalog: RouteCatalog,
}

pub(in crate::ui) struct RouteEditorView {
    pub(super) tx: UnboundedSender<Command>,
    pub(super) palette: Palette,
    pub(super) snap: RouteEditorSnapshot,
    // Default model inline picker
    default_picker_open: bool,
    default_query: String,
    default_page: usize,
    default_search_input: Option<Entity<InputState>>,
    _default_sub: Option<Subscription>,
    // Inline route composer (`route_composer.rs`)
    pub(super) composer_open: bool,
    pub(super) composer_editing_original: Option<String>,
    pub(super) composer_name_input: Option<Entity<InputState>>,
    pub(super) composer_strategy: String,
    pub(super) composer_cross_zone: bool,
    pub(super) composer_decision: Option<Value>,
    pub(super) composer_candidates: Vec<CandidateDraftRow>,
    pub(super) composer_open_provider_picker: Option<usize>,
    pub(super) composer_open_model_picker: Option<usize>,
    pub(super) composer_model_filter: String,
    pub(super) composer_model_filter_input: Option<Entity<InputState>>,
    pub(super) _composer_filter_sub: Option<Subscription>,
    pub(super) composer_error: Option<String>,
    // Inline 2-input model alias editor
    pub(super) editing_alias_original: Option<String>,
    pub(super) alias_key_input: Option<Entity<InputState>>,
    pub(super) alias_target_input: Option<Entity<InputState>>,
    pub(super) alias_error: Option<String>,
    // Folded auto-routes disclosure
    pub(super) show_auto_routes: bool,
    pub(super) auto_query: String,
    pub(super) auto_page: usize,
    pub(super) auto_search_input: Option<Entity<InputState>>,
    _auto_sub: Option<Subscription>,
}

impl RouteEditorView {
    pub(super) fn new(
        tx: UnboundedSender<Command>,
        palette: Palette,
        snap: RouteEditorSnapshot,
    ) -> Self {
        Self {
            tx,
            palette,
            snap,
            default_picker_open: false,
            default_query: String::new(),
            default_page: 0,
            default_search_input: None,
            _default_sub: None,
            composer_open: false,
            composer_editing_original: None,
            composer_name_input: None,
            composer_strategy: "failover".into(),
            composer_cross_zone: false,
            composer_decision: None,
            composer_candidates: Vec::new(),
            composer_open_provider_picker: None,
            composer_open_model_picker: None,
            composer_model_filter: String::new(),
            composer_model_filter_input: None,
            _composer_filter_sub: None,
            composer_error: None,
            editing_alias_original: None,
            alias_key_input: None,
            alias_target_input: None,
            alias_error: None,
            show_auto_routes: false,
            auto_query: String::new(),
            auto_page: 0,
            auto_search_input: None,
            _auto_sub: None,
        }
    }

    pub(super) fn sync(
        &mut self,
        tx: UnboundedSender<Command>,
        palette: Palette,
        next: RouteEditorSnapshot,
    ) -> bool {
        self.tx = tx;
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.snap != next {
            self.snap = next;
            changed = true;
        }
        changed
    }

    pub(super) fn dispatch_save_with_feedback(
        &self,
        next_cfg: RouterConfigDto,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(base) = &self.snap.legacy_base {
            let val = router_config_to_legacy_settings(base, &next_cfg);
            send_hub_request(
                self.tx.clone(),
                Request::SaveRouterSettings(val),
                window,
                cx,
                |view, res, _, _| {
                    if let Err(e) = res {
                        view.composer_error = Some(e);
                    }
                },
            )
            .detach();
        } else {
            let _ = self.tx.send(Command::SaveRouterConfig(next_cfg));
        }
    }

    pub(super) fn dispatch_save(&self, next_cfg: RouterConfigDto) {
        if let Some(base) = &self.snap.legacy_base {
            let val = router_config_to_legacy_settings(base, &next_cfg);
            let _ = self.tx.send(Command::SaveRouterSettings(val));
        } else {
            let _ = self.tx.send(Command::SaveRouterConfig(next_cfg));
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.alias_key_input.is_none() {
            self.alias_key_input =
                Some(cx.new(|cx| {
                    InputState::new(window, cx).placeholder("模型简称，如 sonnet / fast")
                }));
            self.alias_target_input = Some(
                cx.new(|cx| InputState::new(window, cx).placeholder("指向的目标路线或模型名")),
            );
        }
        if self.default_picker_open && self.default_search_input.is_none() {
            let inp = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索路线或模型名…")
                    .default_value(self.default_query.clone())
            });
            let sub = cx.subscribe_in(&inp, window, |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.default_query = state.read(cx).value().to_string();
                    this.default_page = 0;
                    cx.notify();
                }
            });
            self.default_search_input = Some(inp);
            self._default_sub = Some(sub);
        }
        if self.show_auto_routes && self.auto_search_input.is_none() {
            let inp = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索已自动同步的模型或供应商…")
                    .default_value(self.auto_query.clone())
            });
            let sub = cx.subscribe_in(&inp, window, |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.auto_query = state.read(cx).value().to_string();
                    this.auto_page = 0;
                    cx.notify();
                }
            });
            self.auto_search_input = Some(inp);
            self._auto_sub = Some(sub);
        }
    }

    pub(super) fn save_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self
            .alias_key_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let target = self
            .alias_target_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if key.is_empty() || target.is_empty() {
            self.alias_error = Some("请同时填写简称和目标模型名称".into());
            cx.notify();
            return;
        }
        if key == target {
            self.alias_error = Some("模型简称不能与目标名称相同".into());
            cx.notify();
            return;
        }
        let mut next_cfg = self.snap.router_cfg.clone();
        if let Some(orig) = self.editing_alias_original.take() {
            next_cfg.aliases.remove(&orig);
        }
        next_cfg.aliases.insert(key, target);
        self.alias_error = None;
        if let Some(kin) = &self.alias_key_input {
            kin.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        if let Some(tin) = &self.alias_target_input {
            tin.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        }
        self.dispatch_save_with_feedback(next_cfg, window, cx);
        cx.notify();
    }

    pub(super) fn render_candidate_chain(
        &self,
        route: &RouterRouteDto,
        p: &Palette,
        cx: &App,
    ) -> Div {
        let mut row = div().flex().items_center().flex_wrap().gap(px(6.));
        for (c_idx, cand) in route.candidates.iter().enumerate() {
            if c_idx > 0 {
                row = row.child(text(
                    type_scale::CAPTION,
                    p.text_tertiary,
                    if route.strategy == "round_robin" {
                        "·"
                    } else {
                        "→"
                    },
                ));
            }
            let is_peer = cand.target.as_deref() == Some("peer")
                || cand.peer_id.as_deref().is_some_and(|s| !s.is_empty());
            let prov_name = if is_peer {
                let pid = cand.peer_id.as_deref().unwrap_or("远程服务器");
                let pname = self
                    .snap
                    .catalog
                    .peers
                    .iter()
                    .find(|pr| pr.id == pid)
                    .map(|pr| pr.name.as_str())
                    .unwrap_or(pid);
                format!("远程服务器:{pname}")
            } else {
                resolve_provider_display_name(
                    &self.snap.caps,
                    cand.plugin.as_deref(),
                    cand.provider.as_deref(),
                )
            };
            row = row.child(
                div()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .bg(c(p.surface_container_high))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(text(type_scale::CAPTION, p.text_secondary, prov_name))
                    .child(mono(p.text_primary, cand.model.clone(), cx)),
            );
        }
        row
    }

    fn render_default_model_bar(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let hover_bg = state_layer_hover(p, false);
        let (custom_routes, auto_routes) = partition_router_routes(&self.snap.router_cfg.routes);
        let total_routes = self.snap.router_cfg.routes.len();
        let current_def = self.snap.router_cfg.default_route.clone();

        let mut bar = tonal_section(p).px(px(16.)).py(px(12.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            text(type_scale::BODY, p.text_primary, "默认模型")
                                .font_weight(weight(600)),
                        )
                        .child(match &current_def {
                            Some(name) => {
                                mono(p.accent_text, name.clone(), cx).font_weight(weight(600))
                            }
                            None => text(
                                type_scale::SUB,
                                p.text_tertiary,
                                "未指定（按 AI 工具请求的模型名直连）",
                            ),
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(total_routes > 0, |d| {
                            d.child(
                                Button::new("rt-toggle-default-picker")
                                    .label(if self.default_picker_open {
                                        "收起选择器".into()
                                    } else {
                                        format!("切换默认模型（{total_routes}）")
                                    })
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.default_picker_open = !this.default_picker_open;
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(current_def.is_some(), |d| {
                            d.child(
                                Button::new("rt-clear-default")
                                    .label("清除默认")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let mut next = this.snap.router_cfg.clone();
                                        next.default_route = None;
                                        this.dispatch_save(next);
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
        );

        if self.default_picker_open && total_routes > 0 {
            let q = self.default_query.trim().to_ascii_lowercase();
            let all_ordered: Vec<(&RouterRouteDto, bool)> = custom_routes
                .into_iter()
                .map(|r| (r, false))
                .chain(auto_routes.into_iter().map(|r| (r, true)))
                .filter(|(r, _)| q.is_empty() || r.name.to_ascii_lowercase().contains(&q))
                .collect();
            let total_hits = all_ordered.len();
            let total_pages = total_hits.div_ceil(PAGE_SIZE).max(1);
            let cur_page = self.default_page.min(total_pages - 1);
            let slice =
                &all_ordered[cur_page * PAGE_SIZE..((cur_page + 1) * PAGE_SIZE).min(total_hits)];

            let mut picker = div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.));
            if let Some(sinp) = &self.default_search_input {
                picker = picker.child(Input::new(sinp));
            }
            let mut list = div()
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container_high))
                .p(px(4.))
                .flex()
                .flex_col()
                .gap(px(2.));
            for (idx, (r, is_auto)) in slice.iter().copied().enumerate() {
                let is_def = current_def.as_deref() == Some(r.name.as_str());
                let rname = r.name.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("rt-def-opt-{cur_page}-{idx}")))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .when(is_def, |d| d.bg(c(p.primary_container)))
                        .when(!is_def, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(mono(
                                    if is_def {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    },
                                    r.name.clone(),
                                    cx,
                                ))
                                .child(subtle_pill(
                                    p,
                                    if is_auto {
                                        "自动同步"
                                    } else {
                                        "备用路线"
                                    },
                                )),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = this.snap.router_cfg.clone();
                            next.default_route = Some(rname.clone());
                            this.default_picker_open = false;
                            this.dispatch_save(next);
                            cx.notify();
                        })),
                );
            }
            picker = picker.child(list);
            if total_pages > 1 {
                let prev = cur_page.saturating_sub(1);
                let next_p = (cur_page + 1).min(total_pages - 1);
                picker = picker.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!(
                                "第 {} / {total_pages} 页（共 {total_hits} 项）",
                                cur_page + 1
                            ),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(
                                    Button::new("rt-def-prev")
                                        .label("上一页")
                                        .ghost()
                                        .compact()
                                        .disabled(cur_page == 0)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.default_page = prev;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("rt-def-next")
                                        .label("下一页")
                                        .ghost()
                                        .compact()
                                        .disabled(cur_page + 1 >= total_pages)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.default_page = next_p;
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            bar = bar.child(picker);
        }
        bar
    }
}

impl Render for RouteEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let (custom_routes, auto_routes) = partition_router_routes(&self.snap.router_cfg.routes);

        // 1. Default model bar
        let default_bar = self.render_default_model_bar(&p, cx);

        // 2. Custom backup routes + inline composer
        let mut custom_sec = div().flex().flex_col().gap(px(10.)).child(section_heading(
            &p,
            IconName::Replace,
            format!("自定义自动备用路线（{}）", custom_routes.len()),
            Some(
                Button::new("rt-open-inline-composer")
                    .label(
                        if self.composer_open && self.composer_editing_original.is_none() {
                            "收起新建"
                        } else {
                            "+ 新建路线"
                        },
                    )
                    .primary()
                    .compact()
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.composer_open && this.composer_editing_original.is_none() {
                            this.composer_open = false;
                            cx.notify();
                        } else {
                            this.open_new_composer(window, cx);
                        }
                    }))
                    .into_any_element(),
            ),
        ));

        if self.composer_open {
            custom_sec = custom_sec.child(self.render_inline_route_composer(&p, cx));
        }

        if custom_routes.is_empty() && !self.composer_open {
            custom_sec = custom_sec.child(tonal_section(&p).p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未创建自定义备用路线。点击右上角「+ 新建路线」可将多个供应商的模型排成主备顺序，主供应商限流或超时时自动无缝切换。",
            )));
        } else if !custom_routes.is_empty() {
            let mut list_box = tonal_section(&p).overflow_hidden();
            for (idx, route) in custom_routes.iter().copied().enumerate() {
                let is_def =
                    self.snap.router_cfg.default_route.as_deref() == Some(route.name.as_str());
                let strat_label = if route.strategy == "round_robin" {
                    "按权重分配"
                } else {
                    "顺次备用"
                };
                let r_edit = route.clone();
                let r_def = route.name.clone();
                let r_del = route.name.clone();
                let chain = self.render_candidate_chain(route, &p, cx);

                list_box = list_box.child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(8.))
                                        .child(
                                            mono(p.text_primary, route.name.clone(), cx)
                                                .font_weight(weight(600)),
                                        )
                                        .when(is_def, |d| d.child(info_pill(&p, "默认")))
                                        .child(subtle_pill(&p, strat_label))
                                        .when(route.allow_cross_zone_fallback, |d| {
                                            d.child(subtle_pill(&p, "远程服务器备用"))
                                        }),
                                )
                                .child(chain),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .when(!is_def, |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "rt-cust-def-{idx}"
                                        )))
                                        .label("设为默认")
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let mut next = this.snap.router_cfg.clone();
                                                next.default_route = Some(r_def.clone());
                                                this.dispatch_save(next);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!("rt-cust-edit-{idx}")))
                                        .label("编辑")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_edit_composer(
                                                r_edit.clone(),
                                                false,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rt-cust-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let mut next = this.snap.router_cfg.clone();
                                            next.routes.retain(|r| r.name != r_del);
                                            if next.default_route.as_deref() == Some(r_del.as_str())
                                            {
                                                next.default_route = None;
                                            }
                                            this.dispatch_save(next);
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            custom_sec = custom_sec.child(list_box);
        }

        // 3. Inline 2-input `+ 添加别名` model alias table
        let aliases_sec = self.render_aliases_section(&p, &custom_routes, &auto_routes, cx);

        // 4. Folded auto-synced routes
        let mut root = div()
            .debug_selector(|| "route-editor-workspace".to_string())
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(default_bar)
            .child(custom_sec)
            .child(aliases_sec);

        if !auto_routes.is_empty() {
            root = root.child(self.render_auto_routes_disclosure(&p, auto_routes, cx));
        }

        root
    }
}

impl ShellView {
    pub(super) fn route_editor_panel(
        &self,
        live: &LiveMatrix,
        caps: &[ProviderCapabilityInfo],
        router_cfg: &RouterConfigDto,
        cx: &mut Context<Self>,
    ) -> Entity<RouteEditorView> {
        let palette = *self.palette();
        let catalog = build_route_catalog(
            caps,
            &live.keypools,
            &live.provider_models.providers,
            &live.peers,
        );
        let legacy_base = is_legacy_router_only(&live.router_config, &live.router_settings)
            .then(|| live.router_settings.clone());
        let snap = RouteEditorSnapshot {
            router_cfg: router_cfg.clone(),
            legacy_base,
            caps: caps.to_vec(),
            catalog,
        };
        if let Some(existing) = self.models_ui.borrow().route_editor_view.clone() {
            existing.update(cx, |view, cx| {
                if view.sync(live.tx.clone(), palette, snap) {
                    cx.notify();
                }
            });
            return existing;
        }
        let tx = live.tx.clone();
        let created = cx.new(|_| RouteEditorView::new(tx, palette, snap));
        self.models_ui.borrow_mut().route_editor_view = Some(created.clone());
        created
    }
}
