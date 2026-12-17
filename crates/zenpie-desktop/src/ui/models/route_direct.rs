//! Dedicated `直连模型` workspace page inside `PageId::Routing`:
//! - Top header + left-aligned live search bar + right-aligned `勾选建组` / `创建路线` & `取消` controls
//! - Unified grouped non-aggregated model list exposing every enabled provider model
//!   (`{provider_id}/{model_id}`) and remote server model/route (`{peer_id}/{remote_model_id}`)
//!   with instant enable/disable switches (or batch checkboxes in `勾选建组` mode) and copy buttons
//! - Read-only direct-model detail view aligned with custom route detail (`route_detail.rs`),
//!   featuring the header enable/disable switch, 5 borderless read-only property rows,
//!   read-only `节点顺序` container, and `复制线路`.

use std::time::Instant;

use cpui::Ui;
use cpui_icons::IconName;

use super::route_candidates::{CandidatePickerState, render_unified_candidate_list_with_pickers};
use super::route_catalog::{DirectModelEntry, DirectModelSource, format_efforts_compact};
use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{
    PROPERTY_LABEL_W, render_context_property_row, render_reasoning_property_row,
    render_strategy_property_row,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;

#[derive(Default)]
pub(super) struct DirectModelsOutcome {
    pub(super) toggle_enabled: Option<(String, bool)>,
    pub(super) set_default: Option<Option<String>>,
    pub(super) copy_to_custom: Option<DirectModelEntry>,
    pub(super) create_route_from_selected: Option<Vec<DirectModelEntry>>,
    pub(super) copied_id: Option<String>,
}

impl RouteEditorState {
    pub(super) fn render_direct_models_page(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) -> DirectModelsOutcome {
        if let Some(selected_id) = self.selected_direct_model.clone() {
            if let Some(direct) = snap.direct_models.iter().find(|d| d.id == selected_id) {
                return self.render_direct_model_detail(ui, p, snap, direct, read_only);
            }
            self.selected_direct_model = None;
        }
        self.render_direct_models_list(ui, p, snap, read_only)
    }

    fn render_direct_models_list(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &RouteEditorSnapshot,
        read_only: bool,
    ) -> DirectModelsOutcome {
        let mut outcome = DirectModelsOutcome::default();
        let hover_bg = state_layer_hover(p, false);
        self.direct_selected_ids
            .retain(|id| snap.direct_models.iter().any(|m| m.id == *id));
        if read_only || snap.direct_models.is_empty() {
            self.direct_select_mode = false;
            self.direct_selected_ids.clear();
        }
        let selected_count = self.direct_selected_ids.len();

        let q = self.direct_search_query.trim().to_ascii_lowercase();
        let filtered: Vec<&DirectModelEntry> = snap
            .direct_models
            .iter()
            .filter(|m| {
                if q.is_empty() {
                    return true;
                }
                m.id.to_ascii_lowercase().contains(&q)
                    || m.group_label.to_ascii_lowercase().contains(&q)
                    || m.group_id.to_ascii_lowercase().contains(&q)
                    || m.display_name
                        .as_deref()
                        .is_some_and(|dn| dn.to_ascii_lowercase().contains(&q))
            })
            .collect();

        // 1. Page Header
        ui.column().w_fill().gap(3.0).children(|ui| {
            ui.row().items_center().gap(8.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "直连模型").font_weight(weight(600));
                subtle_pill(ui, p, snap.direct_models.len());
            });
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                "直接暴露已启用供应商与远程服务器的模型及线路。",
            );
        });

        // 2. Left-aligned search bar + right-aligned `勾选建组` / (`取消` + `创建路线`) actions
        let mut enter_select_mode = false;
        let mut cancel_select_mode = false;
        let mut create_route_clicked = false;
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row().w(260.0).children(|ui| {
                    ui.text_input(&mut self.direct_search_query)
                        .placeholder("搜索供应商、服务器或模型 ID…")
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                });

                if !read_only {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if self.direct_select_mode {
                            if selected_count > 0 {
                                subtle_pill(ui, p, format!("已选 {selected_count}"));
                            }
                            if ui.button("取消").ghost().clicked() {
                                cancel_select_mode = true;
                            }
                            if ui
                                .button("创建路线")
                                .primary()
                                .disabled(selected_count == 0)
                                .clicked()
                            {
                                create_route_clicked = true;
                            }
                        } else if ui
                            .button("勾选建组")
                            .outline()
                            .disabled(snap.direct_models.is_empty())
                            .clicked()
                        {
                            enter_select_mode = true;
                        }
                    });
                }
            });

        if enter_select_mode {
            self.direct_select_mode = true;
            self.direct_selected_ids.clear();
        } else if cancel_select_mode {
            self.direct_select_mode = false;
            self.direct_selected_ids.clear();
        } else if create_route_clicked {
            let selected_entries: Vec<DirectModelEntry> = self
                .direct_selected_ids
                .iter()
                .filter_map(|id| snap.direct_models.iter().find(|m| m.id == *id).cloned())
                .collect();
            if !selected_entries.is_empty() {
                outcome.create_route_from_selected = Some(selected_entries);
                self.direct_select_mode = false;
                self.direct_selected_ids.clear();
            }
        }

        hairline_h(ui, p);

        if filtered.is_empty() {
            let (empty_title, empty_desc) = if !q.is_empty() {
                (
                    "无匹配直连模型",
                    "请尝试调整搜索关键词，或清空搜索框查看全部直连模型。",
                )
            } else {
                (
                    "暂无直连模型",
                    "在「模型供应商」中配置密钥并启用模型，或接入远程服务器后，将直接以「供应商/模型」或「服务器/模型」形式展示在此处。",
                )
            };
            empty_state_card(ui, p, IconName::Layers, empty_title, empty_desc, |_| {});
            return outcome;
        }

        // 3. Group rows by provider / remote server while preserving source order
        let mut groups: Vec<(DirectModelSource, &str, &str, Vec<&DirectModelEntry>)> = Vec::new();
        for item in filtered {
            if let Some(last) = groups.last_mut()
                && last.0 == item.source
                && last.1 == item.group_id
            {
                last.3.push(item);
            } else {
                groups.push((
                    item.source,
                    item.group_id.as_str(),
                    item.group_label.as_str(),
                    vec![item],
                ));
            }
        }

        let mut open_detail_id: Option<String> = None;
        let mut toggled_select_id: Option<String> = None;
        let select_mode = !read_only && self.direct_select_mode;

        for (source, group_id, group_label, items) in groups {
            let group_key = match source {
                DirectModelSource::Provider => format!("provider::{group_id}"),
                DirectModelSource::Server => format!("server::{group_id}"),
            };
            ui.key(&group_key, |ui| {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, group_label)
                                    .font_weight(weight(600));
                                if group_label != group_id {
                                    mono_text(ui, p.text_tertiary, group_id);
                                }
                                subtle_pill(ui, p, items.len());
                            });
                        });

                    ui.column()
                        .w_fill()
                        .p(1.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.elevated))
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            for (idx, item) in items.iter().enumerate() {
                                if idx > 0 {
                                    hairline_h(ui, p);
                                }
                                let enabled = !snap.router_cfg.is_direct_model_disabled(&item.id);
                                let is_def = snap.router_cfg.default_route.as_deref()
                                    == Some(item.id.as_str());
                                let copied_here =
                                    self.copied_route.as_ref().is_some_and(|(n, until)| {
                                        n == &item.id && Instant::now() < *until
                                    });
                                let is_checked =
                                    self.direct_selected_ids.iter().any(|id| id == &item.id);
                                ui.key(&item.id, |ui| {
                                    let mut row_action_taken = false;
                                    let (_, resp) = ui
                                        .row()
                                        .w_fill()
                                        .px(12.0)
                                        .py(9.0)
                                        .items_center()
                                        .justify_between()
                                        .flex_wrap()
                                        .gap(8.0)
                                        .hover(|h| h.bg(hover_bg))
                                        .children_with_response(|ui| {
                                            ui.row()
                                                .min_w(0.0)
                                                .items_center()
                                                .flex_wrap()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    if !read_only {
                                                        if select_mode {
                                                            let mut next_checked = is_checked;
                                                            if ui
                                                                .checkbox(&mut next_checked, "")
                                                                .changed()
                                                            {
                                                                row_action_taken = true;
                                                                toggled_select_id =
                                                                    Some(item.id.clone());
                                                            }
                                                        } else {
                                                            let mut next_enabled = enabled;
                                                            if ui
                                                                .switch(&mut next_enabled, "")
                                                                .changed()
                                                            {
                                                                row_action_taken = true;
                                                                outcome.toggle_enabled = Some((
                                                                    item.id.clone(),
                                                                    next_enabled,
                                                                ));
                                                            }
                                                        }
                                                    }
                                                    mono_text(
                                                        ui,
                                                        if enabled || select_mode {
                                                            p.text_primary
                                                        } else {
                                                            p.text_tertiary
                                                        },
                                                        &item.id,
                                                    )
                                                    .font_weight(weight(500));
                                                    if ui
                                                        .button("复制模型 ID")
                                                        .icon(if copied_here {
                                                            IconName::Check
                                                        } else {
                                                            IconName::Copy
                                                        })
                                                        .icon_only()
                                                        .tooltip(if copied_here {
                                                            "已复制"
                                                        } else {
                                                            "复制模型 ID"
                                                        })
                                                        .ghost()
                                                        .clicked()
                                                    {
                                                        row_action_taken = true;
                                                        outcome.copied_id = Some(item.id.clone());
                                                    }
                                                    if is_def {
                                                        info_pill(ui, p, "默认");
                                                    }
                                                    if !enabled && read_only {
                                                        subtle_pill(ui, p, "已停用");
                                                    }
                                                });

                                            ui.row().items_center().flex_wrap().gap(6.0).children(
                                                |ui| {
                                                    if let Some(ctx) = item.context_window {
                                                        subtle_pill(
                                                            ui,
                                                            p,
                                                            format_context_tokens(ctx),
                                                        );
                                                    }
                                                    if !item.reasoning_efforts.is_empty() {
                                                        subtle_pill(
                                                            ui,
                                                            p,
                                                            format_efforts_compact(
                                                                &item.reasoning_efforts,
                                                            ),
                                                        );
                                                    }
                                                    if !select_mode {
                                                        ui.icon(IconName::ChevronRight)
                                                            .size(13.0)
                                                            .text_color(c(p.text_tertiary));
                                                    }
                                                },
                                            );
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if !row_action_taken && resp.clicked() {
                                        if select_mode {
                                            toggled_select_id = Some(item.id.clone());
                                        } else {
                                            open_detail_id = Some(item.id.clone());
                                        }
                                    }
                                });
                            }
                        });
                });
            });
        }

        if let Some(id) = toggled_select_id {
            if self.direct_selected_ids.iter().any(|x| x == &id) {
                self.direct_selected_ids.retain(|x| x != &id);
            } else {
                self.direct_selected_ids.push(id);
            }
        }
        if let Some(id) = open_detail_id {
            self.selected_direct_model = Some(id);
        }

        outcome
    }

    /// Render the read-only detail canvas for a direct model, visually aligned with `route_detail.rs`.
    fn render_direct_model_detail(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &RouteEditorSnapshot,
        direct: &DirectModelEntry,
        read_only: bool,
    ) -> DirectModelsOutcome {
        let mut outcome = DirectModelsOutcome::default();
        let mut go_back = false;
        let is_enabled = !snap.router_cfg.is_direct_model_disabled(&direct.id);
        let is_def = snap.router_cfg.default_route.as_deref() == Some(direct.id.as_str());
        let copied_here = self
            .copied_route
            .as_ref()
            .is_some_and(|(n, until)| n == &direct.id && Instant::now() < *until);

        // Back button to direct models list
        ui.row().w_fill().items_center().children(|ui| {
            if ui.button("← 返回").ghost().clicked() {
                go_back = true;
            }
        });

        // 1. Header Bar (aligned with `route_detail.rs`)
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    if !read_only {
                        let mut next_enabled = is_enabled;
                        if ui.switch(&mut next_enabled, "").changed() {
                            outcome.toggle_enabled = Some((direct.id.clone(), next_enabled));
                        }
                    }
                    let mut id_display = direct.id.clone();
                    ui.text_input(&mut id_display).read_only().w(200.0);
                    if ui
                        .button("复制模型 ID")
                        .icon(if copied_here {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .icon_only()
                        .tooltip(if copied_here {
                            "已复制"
                        } else {
                            "复制模型 ID"
                        })
                        .ghost()
                        .clicked()
                    {
                        outcome.copied_id = Some(direct.id.clone());
                    }
                    if read_only && is_def {
                        info_pill(ui, p, "默认");
                    }
                    if read_only && !is_enabled {
                        subtle_pill(ui, p, "已停用");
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
                                Some(direct.id.clone())
                            });
                        }
                        if ui.button("复制线路").primary().clicked() {
                            outcome.copy_to_custom = Some(direct.clone());
                        }
                    });
                }
            });

        hairline_h(ui, p);

        // 2. Read-only Borderless Key-Value Property Rows (exact same order as `route_detail.rs`)
        let single_cand = [direct.candidate.clone()];
        let auto_efforts = if !direct.reasoning_efforts.is_empty() {
            direct.reasoning_efforts.clone()
        } else {
            snap.catalog.derive_route_reasoning_efforts(&single_cand)
        };
        let auto_ctx = direct
            .context_window
            .or_else(|| snap.catalog.derive_route_context_window(&single_cand));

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
                    let shown = direct
                        .display_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("—");
                    label(ui, type_scale::BODY, p.text_primary, shown);
                });

            hairline_h(ui, p);

            // Row 2: 别名
            let scoped_aliases: Vec<&str> = snap
                .router_cfg
                .aliases
                .iter()
                .filter(|(_, target)| target.as_str() == direct.id)
                .map(|(k, _)| k.as_str())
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
                        if scoped_aliases.is_empty() {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                        } else {
                            for alias_k in &scoped_aliases {
                                ui.row()
                                    .px(9.0)
                                    .py(4.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .items_center()
                                    .children(|ui| {
                                        mono_text(ui, p.text_primary, *alias_k)
                                            .font_weight(weight(600));
                                    });
                            }
                        }
                    });
                });

            hairline_h(ui, p);

            // Row 3: 推理范围 (read-only)
            let _ = render_reasoning_property_row(ui, p, &auto_efforts, &[], false, true, false);

            hairline_h(ui, p);

            // Row 4: 上下文长度 (read-only)
            let mut dummy_input = String::new();
            let mut dummy_focused = false;
            let _ = render_context_property_row(
                ui,
                p,
                auto_ctx,
                None,
                &mut dummy_input,
                &mut dummy_focused,
                true,
            );

            hairline_h(ui, p);

            // Row 5: 路由策略 (read-only)
            let _ = render_strategy_property_row(ui, p, &snap.router_schema, "failover", true);
        });

        // 3. Read-only Unified Candidate Chain Container (节点顺序)
        let mut dummy_prov = None;
        let mut dummy_model = None;
        let mut dummy_filter = String::new();
        let _ = render_unified_candidate_list_with_pickers(
            ui,
            p,
            snap,
            "failover",
            &single_cand,
            CandidatePickerState {
                open_provider_picker: &mut dummy_prov,
                open_model_picker: &mut dummy_model,
                model_filter: &mut dummy_filter,
            },
            true,
        );

        if go_back {
            self.selected_direct_model = None;
        }

        outcome
    }
}
