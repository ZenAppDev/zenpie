//! Inline expandable route composer card (`surface_container_low`) inside `自动备用路线`:
//! - Route name input
//! - `顺次备用` (`failover`) / `按权重分配` (`round_robin`) spring segmented toggle
//! - `切换到远程服务器备用` (`allow_cross_zone_fallback`) toggle
//! - Ordered candidate rows (`#1 主用`, `#2 备用`...) with `供应商 ▾` inline picker (local providers +
//!   `远程服务器`), `模型 ▾` inline searchable model picker + input, format tags, and `↑ / ↓ / ×`!

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{RouterCandidateDto, RouterRouteDto};

use super::route_editor::RouteEditorView;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, info_pill, mono, subtle_pill, text, weight};
use crate::ui::key_sheet::{field_label, format_protocols_line, sheet_error_box};
use crate::ui::motion::{state_layer_hover, themed_segmented_tab_bar};

pub(super) struct CandidateDraftRow {
    pub(super) dto: RouterCandidateDto,
    pub(super) model_input: Entity<InputState>,
    pub(super) _sub: Subscription,
}

impl RouteEditorView {
    pub(super) fn open_new_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_composer_name_input(window, cx);
        self.composer_editing_original = None;
        self.composer_strategy = "failover".into();
        self.composer_cross_zone = false;
        self.composer_decision = None;
        self.composer_open_provider_picker = None;
        self.composer_open_model_picker = None;
        self.composer_error = None;
        if let Some(name_in) = &self.composer_name_input {
            name_in.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            name_in.focus_handle(cx).focus(window, cx);
        }
        let first_dto = self.snap.catalog.default_candidate_dto();
        self.composer_candidates = vec![self.make_candidate_row(first_dto, window, cx)];
        self.composer_open = true;
        cx.notify();
    }

    pub(super) fn open_edit_composer(
        &mut self,
        route: RouterRouteDto,
        promote_from_auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_composer_name_input(window, cx);
        self.composer_editing_original = (!promote_from_auto).then(|| route.name.clone());
        self.composer_strategy = if route.strategy == "round_robin" {
            "round_robin".into()
        } else {
            "failover".into()
        };
        self.composer_cross_zone = route.allow_cross_zone_fallback;
        self.composer_decision = route.decision;
        self.composer_open_provider_picker = None;
        self.composer_open_model_picker = None;
        self.composer_error = None;
        if let Some(name_in) = &self.composer_name_input {
            name_in.update(cx, |s, cx| s.set_value(route.name, window, cx));
        }
        let mut rows: Vec<CandidateDraftRow> = route
            .candidates
            .into_iter()
            .map(|dto| self.make_candidate_row(dto, window, cx))
            .collect();
        if rows.is_empty() {
            rows.push(self.make_candidate_row(
                self.snap.catalog.default_candidate_dto(),
                window,
                cx,
            ));
        }
        self.composer_candidates = rows;
        self.composer_open = true;
        cx.notify();
    }

    fn ensure_composer_name_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_name_input.is_none() {
            self.composer_name_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("路线名称（供 AI 工具填写的 model 名，例如 claude-main / coding）")
            }));
        }
        if self.composer_model_filter_input.is_none() {
            let inp =
                cx.new(|cx| InputState::new(window, cx).placeholder("筛选该供应商的可用模型…"));
            let sub = cx.subscribe_in(&inp, window, |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.composer_model_filter = state.read(cx).value().to_string();
                    cx.notify();
                }
            });
            self.composer_model_filter_input = Some(inp);
            self._composer_filter_sub = Some(sub);
        }
    }

    pub(super) fn make_candidate_row(
        &self,
        dto: RouterCandidateDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CandidateDraftRow {
        let init_model = dto.model.clone();
        let inp = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("选择或输入模型 ID…")
                .default_value(init_model)
        });
        let sub = cx.subscribe_in(&inp, window, |this, state, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                let val = state.read(cx).value().trim().to_string();
                for row in &mut this.composer_candidates {
                    if &row.model_input == state {
                        row.dto.model = val;
                        break;
                    }
                }
                cx.notify();
            }
        });
        CandidateDraftRow {
            dto,
            model_input: inp,
            _sub: sub,
        }
    }

    fn save_composed_route(&mut self, cx: &mut Context<Self>) {
        let name = self
            .composer_name_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            self.composer_error = Some("请填写路线名称".into());
            cx.notify();
            return;
        }

        let mut candidates: Vec<RouterCandidateDto> = Vec::new();
        for row in &self.composer_candidates {
            let mut dto = row.dto.clone();
            let typed_model = row.model_input.read(cx).value().trim().to_string();
            dto.model = typed_model;
            if dto.model.is_empty() {
                self.composer_error = Some("请为每个节点选择或输入模型名称".into());
                cx.notify();
                return;
            }
            candidates.push(dto);
        }
        if candidates.is_empty() {
            self.composer_error = Some("一条路线至少需要 1 个候选供应商模型".into());
            cx.notify();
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

        let mut next_cfg = self.snap.router_cfg.clone();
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
        self.dispatch_save(next_cfg);
        cx.notify();
    }

    pub(super) fn render_inline_route_composer(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let hover_bg = state_layer_hover(p, false);
        let is_edit = self.composer_editing_original.is_some();

        let strat_idx = usize::from(self.composer_strategy == "round_robin");
        let entity_strat = cx.entity().downgrade();
        let strat_tabs = themed_segmented_tab_bar(
            "route-composer-strategy",
            ["顺次备用", "按权重分配"],
            strat_idx,
            true,
            p,
            move |&idx, _window, cx| {
                if let Some(view) = entity_strat.upgrade() {
                    view.update(cx, |this, cx| {
                        this.composer_strategy = if idx == 1 {
                            "round_robin".into()
                        } else {
                            "failover".into()
                        };
                        cx.notify();
                    });
                }
            },
        );

        let mut card = div()
            .debug_selector(|| "inline-route-composer-card".to_string())
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.surface_container_low))
            .border_1()
            .border_color(c(p.border_strong))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::GROUP,
                            p.text_primary,
                            if is_edit {
                                "编辑自动备用路线"
                            } else {
                                "新建自动备用路线"
                            },
                        )
                        .font_weight(weight(600)),
                    )
                    .child(strat_tabs),
            );

        if let Some(err) = &self.composer_error {
            card = card.child(sheet_error_box(err, cx));
        }

        if let Some(name_in) = &self.composer_name_input {
            card = card
                .child(field_label(
                    "路线名称",
                    Some("主模型限流或超时时自动按下方顺序切换备用供应商"),
                    cx,
                ))
                .child(Input::new(name_in));
        }

        // Candidate ordered rows
        let total_cands = self.composer_candidates.len();
        let mut cand_list = div().flex().flex_col().gap(px(8.));
        for (idx, row) in self.composer_candidates.iter().enumerate() {
            let is_peer = row.dto.target.as_deref() == Some("peer")
                || row.dto.peer_id.as_deref().is_some_and(|s| !s.is_empty());
            let provider_label = if is_peer {
                let pid = row.dto.peer_id.as_deref().unwrap_or_default();
                let pname = self
                    .snap
                    .catalog
                    .peers
                    .iter()
                    .find(|pr| pr.id == pid)
                    .map(|pr| pr.name.as_str())
                    .unwrap_or(pid);
                format!("远程服务器：{pname} ▾")
            } else {
                let found = self.snap.catalog.providers.iter().find(|opt| {
                    Some(opt.plugin_id.as_str()) == row.dto.plugin.as_deref()
                        && Some(opt.provider_id.as_str()) == row.dto.provider.as_deref()
                });
                let name = found
                    .map(|f| f.name.as_str())
                    .or(row.dto.provider.as_deref())
                    .unwrap_or("选择供应商");
                format!("{name} ▾")
            };

            let provider_models = if is_peer {
                &[][..]
            } else {
                self.snap
                    .catalog
                    .providers
                    .iter()
                    .find(|opt| {
                        Some(opt.plugin_id.as_str()) == row.dto.plugin.as_deref()
                            && Some(opt.provider_id.as_str()) == row.dto.provider.as_deref()
                    })
                    .map_or(&[][..], |opt| opt.models.as_slice())
            };

            let proto_tags = if !row.dto.protocols.is_empty() {
                row.dto.protocols.clone()
            } else if let Some(pr) = &row.dto.protocol {
                vec![pr.clone()]
            } else {
                Vec::new()
            };

            let rank_badge = if idx == 0 {
                info_pill(p, "#1 主用")
            } else {
                subtle_pill(p, format!("#{} 备用", idx + 1))
            };

            let prov_open = self.composer_open_provider_picker == Some(idx);
            let model_open = self.composer_open_model_picker == Some(idx);

            let mut cand_box = div()
                .p(px(10.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(260.))
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(rank_badge)
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "rc-prov-pick-btn-{idx}"
                                    )))
                                    .label(provider_label)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.composer_open_provider_picker == Some(idx) {
                                            this.composer_open_provider_picker = None;
                                        } else {
                                            this.composer_open_provider_picker = Some(idx);
                                            this.composer_open_model_picker = None;
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(170.))
                                        .child(Input::new(&row.model_input)),
                                )
                                .when(!provider_models.is_empty(), |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "rc-model-pick-btn-{idx}"
                                        )))
                                        .label(format!("模型 ({}) ▾", provider_models.len()))
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                if this.composer_open_model_picker == Some(idx) {
                                                    this.composer_open_model_picker = None;
                                                } else {
                                                    this.composer_open_model_picker = Some(idx);
                                                    this.composer_open_provider_picker = None;
                                                    this.composer_model_filter.clear();
                                                    if let Some(finp) =
                                                        &this.composer_model_filter_input
                                                    {
                                                        finp.update(cx, |s, cx| {
                                                            s.set_value(String::new(), window, cx)
                                                        });
                                                    }
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .when(!proto_tags.is_empty(), |d| {
                                    d.child(subtle_pill(p, format_protocols_line(&proto_tags)))
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(
                                    Button::new(SharedString::from(format!("rc-up-{idx}")))
                                        .label("↑")
                                        .ghost()
                                        .compact()
                                        .disabled(idx == 0)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if idx > 0 && idx < this.composer_candidates.len() {
                                                this.composer_candidates.swap(idx - 1, idx);
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rc-down-{idx}")))
                                        .label("↓")
                                        .ghost()
                                        .compact()
                                        .disabled(idx + 1 >= total_cands)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if idx + 1 < this.composer_candidates.len() {
                                                this.composer_candidates.swap(idx, idx + 1);
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rc-rm-{idx}")))
                                        .icon(IconName::Close)
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .disabled(total_cands <= 1)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.composer_candidates.len() > 1
                                                && idx < this.composer_candidates.len()
                                            {
                                                this.composer_candidates.remove(idx);
                                                this.composer_open_provider_picker = None;
                                                this.composer_open_model_picker = None;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                );

            // Inline provider dropdown panel (`本机供应商` + `远程服务器`)
            if prov_open {
                let mut opts_wrap = div().flex().flex_wrap().gap(px(6.)).pt(px(4.));
                for (p_idx, opt) in self.snap.catalog.providers.iter().enumerate() {
                    let opt_clone = opt.clone();
                    opts_wrap = opts_wrap.child(
                        Button::new(SharedString::from(format!("rc-p-opt-{idx}-{p_idx}")))
                            .label(opt.name.clone())
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(cand) = this.composer_candidates.get_mut(idx) {
                                    let first_m = opt_clone.models.first();
                                    let protos = first_m
                                        .filter(|m| !m.protocols.is_empty())
                                        .map(|m| m.protocols.clone())
                                        .unwrap_or_else(|| opt_clone.default_protocols.clone());
                                    let next_model = first_m
                                        .map(|m| m.id.clone())
                                        .unwrap_or_else(|| cand.dto.model.clone());
                                    cand.dto.target = Some("provider".into());
                                    cand.dto.peer_id = None;
                                    cand.dto.plugin = Some(opt_clone.plugin_id.clone());
                                    cand.dto.provider = Some(opt_clone.provider_id.clone());
                                    cand.dto.pool = (opt_clone.default_pool
                                        != opt_clone.provider_id)
                                        .then(|| opt_clone.default_pool.clone());
                                    cand.dto.protocol =
                                        (protos.len() == 1).then(|| protos[0].clone());
                                    cand.dto.protocols =
                                        if protos.len() > 1 { protos } else { Vec::new() };
                                    cand.dto.model = next_model.clone();
                                    cand.model_input.update(cx, |s, cx| {
                                        s.set_value(next_model, window, cx);
                                    });
                                }
                                this.composer_open_provider_picker = None;
                                cx.notify();
                            })),
                    );
                }
                for (r_idx, peer) in self.snap.catalog.peers.iter().enumerate() {
                    let peer_id = peer.id.clone();
                    let peer_lbl = format!("远程服务器：{}", peer.name);
                    opts_wrap = opts_wrap.child(
                        Button::new(SharedString::from(format!("rc-peer-opt-{idx}-{r_idx}")))
                            .label(peer_lbl)
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(cand) = this.composer_candidates.get_mut(idx) {
                                    cand.dto.target = Some("peer".into());
                                    cand.dto.peer_id = Some(peer_id.clone());
                                    cand.dto.plugin = None;
                                    cand.dto.provider = None;
                                    cand.dto.pool = None;
                                }
                                this.composer_cross_zone = true;
                                this.composer_open_provider_picker = None;
                                cx.notify();
                            })),
                    );
                }
                cand_box = cand_box.child(opts_wrap);
            }

            // Inline searchable model picker
            if model_open && !provider_models.is_empty() {
                let q = self.composer_model_filter.trim().to_ascii_lowercase();
                let mut m_list = div()
                    .max_h(px(180.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_wrap()
                    .gap(px(5.));
                for (m_idx, m) in provider_models
                    .iter()
                    .filter(|m| q.is_empty() || m.id.to_ascii_lowercase().contains(&q))
                    .take(60)
                    .enumerate()
                {
                    let mid = m.id.clone();
                    let mprotos = m.protocols.clone();
                    m_list = m_list.child(
                        div()
                            .id(SharedString::from(format!("rc-m-opt-{idx}-{m_idx}")))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                            .cursor_pointer()
                            .bg(c(p.surface_container_high))
                            .hover(move |d| d.bg(hover_bg))
                            .child(mono(p.text_primary, mid.clone(), cx))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(cand) = this.composer_candidates.get_mut(idx) {
                                    cand.dto.model = mid.clone();
                                    cand.dto.protocol =
                                        (mprotos.len() == 1).then(|| mprotos[0].clone());
                                    cand.dto.protocols = if mprotos.len() > 1 {
                                        mprotos.clone()
                                    } else {
                                        Vec::new()
                                    };
                                    cand.model_input.update(cx, |s, cx| {
                                        s.set_value(mid.clone(), window, cx);
                                    });
                                }
                                this.composer_open_model_picker = None;
                                cx.notify();
                            })),
                    );
                }
                let mut picker_panel = div().pt(px(4.)).flex().flex_col().gap(px(6.));
                if let Some(finp) = &self.composer_model_filter_input {
                    picker_panel = picker_panel.child(Input::new(finp));
                }
                cand_box = cand_box.child(picker_panel.child(m_list));
            }

            cand_list = cand_list.child(cand_box);
        }

        card = card.child(cand_list).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    Button::new("rc-add-candidate")
                        .label("+ 添加备用供应商节点")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            let dto = this.snap.catalog.default_candidate_dto();
                            let row = this.make_candidate_row(dto, window, cx);
                            this.composer_candidates.push(row);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "切换到远程服务器备用",
                        ))
                        .child(
                            Switch::new("rc-cross-zone-switch")
                                .checked(self.composer_cross_zone)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.composer_cross_zone = *checked;
                                    cx.notify();
                                })),
                        ),
                ),
        );

        card.child(
            div()
                .pt(px(4.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("rc-cancel")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.composer_open = false;
                            this.composer_error = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("rc-save")
                        .label("保存路线")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_composed_route(cx);
                        })),
                ),
        )
    }
}
