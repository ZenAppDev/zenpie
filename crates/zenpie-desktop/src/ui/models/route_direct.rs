use super::route_candidates::{CandidatePickerState, render_unified_candidate_list_with_pickers};
use super::route_catalog::{DirectModelEntry, DirectModelSource, format_efforts_compact};
use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use super::route_reasoning::{
    alias_chip, default_route_btn, property_row, render_context_property_row,
    render_reasoning_property_row, render_strategy_property_row, route_copy_btn,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    state_layer_hover, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;
use cpui::Ui;
use cpui_icons::IconName;
use std::time::Instant;

#[derive(Default)]
pub struct DirectModelsOutcome {
    pub toggle_enabled: Option<(String, bool)>,
    pub set_default: Option<Option<String>>,
    pub copy_to_custom: Option<DirectModelEntry>,
    pub create_route_from_selected: Option<Vec<DirectModelEntry>>,
    pub copied_id: Option<String>,
}

impl RouteEditorState {
    pub fn render_direct_models_page(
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

    pub fn render_direct_models_list(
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
                q.is_empty()
                    || m.id.to_ascii_lowercase().contains(&q)
                    || m.group_label.to_ascii_lowercase().contains(&q)
                    || m.group_id.to_ascii_lowercase().contains(&q)
                    || m.display_name
                        .as_deref()
                        .is_some_and(|dn| dn.to_ascii_lowercase().contains(&q))
            })
            .collect();

        ui.column().w_fill().gap(3.0).show(|ui| {
            ui.row().items_center().gap(8.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "直连模型").font_weight(weight(600));
                subtle_pill(ui, p, snap.direct_models.len());
            });
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                "直接暴露已启用供应商与远程服务器的模型及路由。",
            );
        });

        let (mut enter_select, mut cancel_select, mut create_route) = (false, false, false);
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .show(|ui| {
                ui.row().w(260.0).show(|ui| {
                    ui.text_input(&mut self.direct_search_query)
                        .placeholder("搜索供应商、服务器或模型 ID…")
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                });
                if !read_only {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        if self.direct_select_mode {
                            if selected_count > 0 {
                                subtle_pill(ui, p, format!("已选 {selected_count}"));
                            }
                            if ui.button("取消").ghost().clicked() {
                                cancel_select = true;
                            }
                            if ui
                                .button("创建路线")
                                .primary()
                                .disabled(selected_count == 0)
                                .clicked()
                            {
                                create_route = true;
                            }
                        } else if ui
                            .button("勾选建组")
                            .outline()
                            .disabled(snap.direct_models.is_empty())
                            .clicked()
                        {
                            enter_select = true;
                        }
                    });
                }
            });

        if enter_select || cancel_select {
            self.direct_select_mode = enter_select;
            self.direct_selected_ids.clear();
        } else if create_route {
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
            let (title, desc) = if !q.is_empty() {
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
            empty_state_card(ui, p, IconName::Layers, title, desc, |_| {});
            return outcome;
        }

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

        let (mut open_detail_id, mut toggled_select_id) = (None, None);
        let select_mode = !read_only && self.direct_select_mode;
        for (source, group_id, group_label, items) in groups {
            let group_key = format!(
                "{}::{group_id}",
                if source == DirectModelSource::Provider {
                    "provider"
                } else {
                    "server"
                }
            );
            ui.key(&group_key, |ui| {
                ui.column().w_fill().gap(8.0).show(|ui| {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, group_label)
                            .font_weight(weight(600));
                        if group_label != group_id {
                            mono_text(ui, p.text_tertiary, group_id);
                        }
                        subtle_pill(ui, p, items.len());
                    });
                    ui.column()
                        .w_fill()
                        .p(1.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.elevated))
                        .border(1.0, c(p.hairline))
                        .show(|ui| {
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
                                let is_checked = self.direct_selected_ids.contains(&item.id);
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
                                        .show_with_response(|ui| {
                                            ui.row()
                                                .min_w(0.0)
                                                .items_center()
                                                .flex_wrap()
                                                .gap(8.0)
                                                .show(|ui| {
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
                                                    if route_copy_btn(
                                                        ui,
                                                        copied_here,
                                                        "复制模型 ID",
                                                    ) {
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
                                            ui.row().items_center().flex_wrap().gap(6.0).show(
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
            if self.direct_selected_ids.contains(&id) {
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

    pub fn render_direct_model_detail(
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

        ui.row().w_fill().items_center().show(|ui| {
            if ui.button("← 返回").ghost().clicked() {
                go_back = true;
            }
        });
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .show(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).show(|ui| {
                    if !read_only {
                        let mut next_enabled = is_enabled;
                        if ui.switch(&mut next_enabled, "").changed() {
                            outcome.toggle_enabled = Some((direct.id.clone(), next_enabled));
                        }
                    }
                    let mut id_display = direct.id.clone();
                    ui.text_input(&mut id_display).read_only().w(200.0);
                    if route_copy_btn(ui, copied_here, "复制模型 ID") {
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
                    ui.row().items_center().gap(6.0).show(|ui| {
                        if default_route_btn(ui, is_def) {
                            outcome.set_default = Some((!is_def).then(|| direct.id.clone()));
                        }
                        if ui.button("复制路由").primary().clicked() {
                            outcome.copy_to_custom = Some(direct.clone());
                        }
                    });
                }
            });
        hairline_h(ui, p);

        let single_cand = [direct.candidate.clone()];
        let auto_efforts = if !direct.reasoning_efforts.is_empty() {
            direct.reasoning_efforts.clone()
        } else {
            snap.catalog.derive_route_reasoning_efforts(&single_cand)
        };
        let auto_ctx = direct
            .context_window
            .or_else(|| snap.catalog.derive_route_context_window(&single_cand));

        ui.column().w_fill().gap(0.0).show(|ui| {
            property_row(ui, p, "显示名称", |ui| {
                let shown = direct
                    .display_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("—");
                label(ui, type_scale::BODY, p.text_primary, shown);
            });
            hairline_h(ui, p);
            let scoped_aliases: Vec<&str> = snap
                .router_cfg
                .aliases
                .iter()
                .filter(|(_, target)| target.as_str() == direct.id)
                .map(|(k, _)| k.as_str())
                .collect();
            property_row(ui, p, "别名", |ui| {
                ui.flow().min_w(0.0).gap(6.0).show(|ui| {
                    if scoped_aliases.is_empty() {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                    } else {
                        for alias_k in &scoped_aliases {
                            alias_chip(ui, p, alias_k, false);
                        }
                    }
                });
            });
            hairline_h(ui, p);
            let _ = render_reasoning_property_row(ui, p, &auto_efforts, &[], false, true, false);
            hairline_h(ui, p);
            let (mut dummy_input, mut dummy_focused) = (String::new(), false);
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
            let _ = render_strategy_property_row(ui, p, &snap.router_schema, "failover", true);
        });

        let (mut dummy_prov, mut dummy_model, mut dummy_filter) = (None, None, String::new());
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
