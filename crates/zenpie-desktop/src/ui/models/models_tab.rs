use super::capabilities::{
    ModelCapabilityFilter, model_has_image_gen, model_has_reasoning, model_has_video_gen,
    model_has_vision, model_has_web_search,
};
use super::catalog::ProviderBrandGroup;
use crate::ui::components::{
    ContainerDynExt, c, hairline_h, info_pill, label, mono_text, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{
    compute_model_selection_request, format_context_tokens, format_protocol_name, sheet_error_box,
};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::state::LiveMatrix;
use cpui::{Align, Ui};
use cpui_icons::IconName;
use desktop_model::session::Command;
use desktop_model::session::SessionClient;
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::{BTreeMap, BTreeSet};
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem, UpdateProviderCustomModelsRequest};

const MAX_VISIBLE_MODEL_ROWS: usize = 120;

#[derive(Clone, PartialEq)]
pub struct ModelsTabSnapshot {
    pub group_key: String,
    pub plugin_id: String,
    pub active_provider_id: String,
    pub active_provider_name: String,
    pub provider_protocols: BTreeSet<String>,
    pub models: Vec<ProviderModelItem>,
    pub custom_models: Vec<String>,
    pub selection_mode: String,
    pub fetch_status: Option<ProviderModelFetchStatus>,
    pub fetch_error: Option<String>,
    pub refreshing: bool,
}

pub enum ModelsTabAction {
    GotoKeysTab,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelVariantGroup {
    base: ProviderModelItem,
    variants: Vec<ProviderModelItem>,
}

fn is_provider_slug(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn variant_provider_label(m: &ProviderModelItem) -> Option<&str> {
    m.provider_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            m.name
                .rsplit_once(" · ")
                .map(|(_, p)| p.trim())
                .filter(|p| !p.is_empty())
        })
}

fn variant_identity(m: &ProviderModelItem, known_ids: &BTreeSet<&str>) -> Option<(String, String)> {
    if let Some(slug) = m
        .provider_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| is_provider_slug(s))
        && let Some(base) = m.id.strip_suffix(&format!(":{slug}"))
        && known_ids.contains(base)
    {
        return Some((
            base.to_string(),
            variant_provider_label(m).unwrap_or(slug).to_string(),
        ));
    }
    let (base, slug) = m.id.rsplit_once(':')?;
    if !is_provider_slug(slug) || !base.contains('/') || !known_ids.contains(base) {
        return None;
    }
    Some((
        base.to_string(),
        variant_provider_label(m).unwrap_or(slug).to_string(),
    ))
}

fn build_variant_groups(models: &[ProviderModelItem]) -> Vec<ModelVariantGroup> {
    let known: BTreeSet<&str> = models.iter().map(|m| m.id.as_str()).collect();
    let mut variants_by_base: BTreeMap<String, Vec<(String, ProviderModelItem)>> = BTreeMap::new();
    let mut bases = Vec::new();
    for m in models {
        match variant_identity(m, &known) {
            Some((base, label)) if base != m.id => variants_by_base
                .entry(base)
                .or_default()
                .push((label, m.clone())),
            _ => bases.push(m),
        }
    }
    bases.sort_by_key(|m| {
        (
            desktop_model::model_names::item_title(m)
                .trim()
                .to_lowercase(),
            m.id.clone(),
        )
    });
    bases
        .into_iter()
        .map(|base| {
            let mut variants = variants_by_base.remove(&base.id).unwrap_or_default();
            variants.sort_by_key(|(provider, m)| (provider.to_lowercase(), m.id.clone()));
            ModelVariantGroup {
                base: base.clone(),
                variants: variants.into_iter().map(|(_, m)| m).collect(),
            }
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct ProviderModelsTabState {
    pub last_group_key: String,
    pub last_provider_id: String,
    pub last_models: Vec<ProviderModelItem>,
    pub last_selection_mode: String,
    pub initialized: bool,
    pub enabled_set: BTreeSet<String>,
    pub prefer_allowlist: bool,
    pub only_enabled: bool,
    pub cap_filter: ModelCapabilityFilter,
    pub search_query: String,
    pub custom_model_input: String,
    pub expanded_models: BTreeSet<String>,
    pub show_all_models: bool,
}

struct ModelRowView<'a> {
    hover_bg: cpui::Color,
    title: &'a str,
    subtitle: Option<&'a str>,
    variant_count: usize,
    expandable: Option<bool>,
    indent: f32,
}

impl ProviderModelsTabState {
    pub fn sync_snapshot(&mut self, snap: &ModelsTabSnapshot) {
        let target_changed = !self.initialized
            || self.last_group_key != snap.group_key
            || self.last_provider_id != snap.active_provider_id;
        if target_changed
            || self.last_models != snap.models
            || self.last_selection_mode != snap.selection_mode
        {
            self.enabled_set = snap
                .models
                .iter()
                .filter(|m| m.enabled)
                .map(|m| m.id.clone())
                .collect();
            self.prefer_allowlist = snap.selection_mode == "allowlist";
            if target_changed {
                self.cap_filter = ModelCapabilityFilter::All;
                self.only_enabled = false;
                self.custom_model_input.clear();
                self.expanded_models.clear();
                self.show_all_models = false;
            }
            self.last_group_key = snap.group_key.clone();
            self.last_provider_id = snap.active_provider_id.clone();
            self.last_models = snap.models.clone();
            self.last_selection_mode = snap.selection_mode.clone();
            self.initialized = true;
        }
    }

    pub fn persist_selection(&self, tx: &SessionClient, snap: &ModelsTabSnapshot) {
        let all_ids: Vec<String> = snap.models.iter().map(|m| m.id.clone()).collect();
        let req = compute_model_selection_request(
            &snap.plugin_id,
            &snap.active_provider_id,
            self.prefer_allowlist,
            &all_ids,
            &self.enabled_set,
        );
        let _ = tx.send(Command::UpdateProviderModelsSelection(req));
    }

    fn matches_scope_filter(&self, m: &ProviderModelItem, q: &str) -> bool {
        let cap_ok = match self.cap_filter {
            ModelCapabilityFilter::All => true,
            ModelCapabilityFilter::Enabled => self.enabled_set.contains(&m.id),
            ModelCapabilityFilter::Reasoning => model_has_reasoning(m),
            ModelCapabilityFilter::Vision => model_has_vision(m),
            ModelCapabilityFilter::ImageGen => model_has_image_gen(m),
            ModelCapabilityFilter::VideoGen => model_has_video_gen(m),
            ModelCapabilityFilter::WebSearch => model_has_web_search(m),
        };
        cap_ok
            && (q.is_empty()
                || desktop_model::model_names::matches_search(m, q)
                || [
                    m.owned_by.as_deref(),
                    m.provider_slug.as_deref(),
                    m.provider_name.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|s| s.to_ascii_lowercase().contains(q)))
    }

    fn matches_visible(&self, m: &ProviderModelItem, q: &str) -> bool {
        (!self.only_enabled || self.enabled_set.contains(&m.id)) && self.matches_scope_filter(m, q)
    }

    fn filter_indices(&self, models: &[ProviderModelItem], only_enabled: bool) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                (!only_enabled || self.enabled_set.contains(&m.id))
                    && self.matches_scope_filter(m, &q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn apply_batch_enabled(&mut self, models: &[ProviderModelItem], enable: bool) -> bool {
        let mut changed = false;
        for idx in self.filter_indices(models, false) {
            if let Some(m) = models.get(idx) {
                changed |= if enable {
                    self.enabled_set.insert(m.id.clone())
                } else {
                    self.enabled_set.remove(&m.id)
                };
            }
        }
        changed
    }

    pub fn filtered_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        self.filter_indices(models, self.only_enabled)
    }

    fn render_model_pills(
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &ModelsTabSnapshot,
        m: &ProviderModelItem,
    ) {
        let ctx_tag = m
            .limit
            .as_ref()
            .and_then(|l| l.context)
            .map(format_context_tokens);
        let distinct_protos: Vec<&'static str> = m
            .protocols
            .iter()
            .filter(|proto| {
                !snap
                    .provider_protocols
                    .contains(&desktop_model::agent_sync::normalize_protocol(proto))
            })
            .map(|proto| format_protocol_name(proto))
            .take(2)
            .collect();
        ui.row().items_center().gap(8.0).show(|ui| {
            ui.row().min_w(68.0).items_center().show(|ui| {
                if let Some(ctx_str) = &ctx_tag {
                    subtle_pill(ui, p, ctx_str);
                }
            });
            ui.row()
                .min_w(168.0)
                .items_center()
                .flex_wrap()
                .gap(5.0)
                .show(|ui| {
                    for (on, lbl, is_info) in [
                        (model_has_image_gen(m), "图像生成", true),
                        (model_has_video_gen(m), "视频生成", true),
                        (model_has_reasoning(m), "深度思考", false),
                        (model_has_vision(m), "视觉理解", false),
                        (model_has_web_search(m), "联网搜索", false),
                    ] {
                        if on {
                            if is_info {
                                info_pill(ui, p, lbl);
                            } else {
                                subtle_pill(ui, p, lbl);
                            }
                        }
                    }
                    for proto_lbl in distinct_protos {
                        subtle_pill(ui, p, proto_lbl);
                    }
                });
        });
    }

    fn render_model_row(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &ModelsTabSnapshot,
        m: &ProviderModelItem,
        view: ModelRowView<'_>,
    ) -> (bool, bool, bool) {
        let mut is_on = self.enabled_set.contains(&m.id);
        let is_custom = snap.custom_models.iter().any(|id| id == &m.id);
        let (mut toggled, mut expand_clicked, mut remove_custom) = (false, false, false);
        ui.key(&m.id, |ui| {
            ui.row()
                .w_fill()
                .min_h(52.0)
                .px(16.0)
                .py(10.0)
                .hover(|h| h.bg(view.hover_bg))
                .items_center()
                .justify_between()
                .gap(14.0)
                .show(|ui| {
                    let (_, title_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(140.0)
                        .items_center()
                        .gap(8.0)
                        .show_with_response(|ui| {
                            if view.indent > 0.0 {
                                ui.row().w(view.indent);
                            }
                            if let Some(expanded) = view.expandable {
                                ui.icon(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                            }
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    let fg = if is_on {
                                        p.text_primary
                                    } else {
                                        p.text_secondary
                                    };
                                    label(ui, type_scale::BODY, fg, view.title)
                                        .font_weight(weight(if is_on { 600 } else { 500 }))
                                        .truncate();
                                    if is_custom {
                                        info_pill(ui, p, "自定义");
                                    }
                                    if view.variant_count > 0 {
                                        subtle_pill(
                                            ui,
                                            p,
                                            format!("{} 个供应商", view.variant_count),
                                        );
                                    }
                                });
                                if let Some(sub) = view.subtitle {
                                    mono_text(ui, p.text_tertiary, sub).truncate();
                                }
                            });
                        });
                    if view.expandable.is_some() {
                        pointer_on_hover(ui, &title_resp);
                        expand_clicked = title_resp.clicked();
                    }
                    Self::render_model_pills(ui, p, snap, m);
                    ui.row().items_center().gap(6.0).show(|ui| {
                        if is_custom
                            && ui
                                .button("移除")
                                .icon(IconName::Trash)
                                .ghost()
                                .icon_only()
                                .tooltip("移除该自定义模型 ID")
                                .clicked()
                        {
                            remove_custom = true;
                        }
                        if ui.switch(&mut is_on, "").changed() {
                            if is_on {
                                self.enabled_set.insert(m.id.clone());
                            } else {
                                self.enabled_set.remove(&m.id);
                            }
                            toggled = true;
                        }
                    });
                });
        });
        (toggled, expand_clicked, remove_custom)
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &SessionClient,
        snap: &ModelsTabSnapshot,
    ) -> Option<ModelsTabAction> {
        self.sync_snapshot(snap);
        let hover_bg = state_layer_hover(p, false);
        let total = snap.models.len();
        let enabled_count = snap
            .models
            .iter()
            .filter(|m| self.enabled_set.contains(&m.id))
            .count();
        let mut action = None;
        let mut selection_dirty = false;
        let mut next_custom_models: Option<Vec<String>> = None;

        ui.column().fill().show(|ui| {
            ui.column().w_fill().px(24.0).pt(14.0).pb(10.0).gap(10.0).show(|ui| {
                ui.row().w_fill().items_center().justify_between().flex_wrap().gap(10.0).show(|ui| {
                    ui.row().w_fill().max_w(340.0).show(|ui| {
                        ui.text_input(&mut self.search_query)
                            .placeholder("搜索模型名称、ID 或供应商…")
                            .icon(IconName::Search)
                            .clearable()
                            .w_fill();
                    });
                    ui.row().items_center().gap(8.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, format!("已启用 {enabled_count} / {total}"));
                        if let Some(idx) = segmented_control(ui, p, &["全部", "已启用"], usize::from(self.only_enabled)) {
                            self.only_enabled = idx == 1;
                        }
                        let tip = if snap.refreshing { "正在刷新当前供应商模型列表…" } else { "刷新当前供应商模型列表" };
                        if ui.button("刷新列表").icon(IconName::Refresh).outline().icon_only().tooltip(tip).disabled(snap.refreshing).clicked() {
                            let _ = tx.send(Command::RefreshProviderModels {
                                plugin_id: Some(snap.plugin_id.clone()),
                                provider_id: Some(snap.active_provider_id.clone()),
                                sync_routes: true,
                            });
                        }
                    });
                });

                ui.row().w_fill().items_center().justify_between().flex_wrap().gap(8.0).show(|ui| {
                    ui.row().items_center().flex_wrap().gap(6.0).show(|ui| {
                        for cap in ModelCapabilityFilter::ALL {
                            if cap == ModelCapabilityFilter::Enabled {
                                continue;
                            }
                            let active = self.cap_filter == cap;
                            let (_, resp) = ui
                                .row()
                                .h(28.0)
                                .px(10.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .items_center()
                                .bg(c(if active { p.primary_container } else { p.surface_container }))
                                .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                .show_with_response(|ui| {
                                    label(ui, type_scale::CAPTION, if active { p.accent_text } else { p.text_secondary }, cap.label())
                                        .font_weight(weight(if active { 600 } else { 500 }));
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                self.cap_filter = cap;
                            }
                        }
                    });

                    let batch_targets = self.filter_indices(&snap.models, false);
                    let batch_total = batch_targets.len();
                    let batch_enabled = batch_targets.iter().filter(|&&i| snap.models.get(i).is_some_and(|m| self.enabled_set.contains(&m.id))).count();
                    let tip = if batch_total < total { "对当前筛选结果执行批量启用或停用" } else { "批量启用或停用当前供应商模型" };
                    let batch_trigger = ui.button("批量操作 ▾").outline().disabled(batch_total == 0).tooltip(tip).response();
                    if batch_total > 0 {
                        ui.dropdown_menu(&batch_trigger).align(Align::End).children(|ui| {
                            if ui.menu_item("全部启用").disabled(batch_enabled >= batch_total).clicked() {
                                selection_dirty |= self.apply_batch_enabled(&snap.models, true);
                            }
                            if ui.menu_item("全部停用").disabled(batch_enabled == 0).clicked() {
                                selection_dirty |= self.apply_batch_enabled(&snap.models, false);
                            }
                        });
                    }
                });
                if let Some(err) = &snap.fetch_error {
                    sheet_error_box(ui, p, err);
                }
                if snap.fetch_status != Some(ProviderModelFetchStatus::Unconfigured) {
                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                        ui.row().w_fill().max_w(340.0).show(|ui| {
                            ui.text_input(&mut self.custom_model_input)
                                .placeholder("手动补充模型 ID（如新发布模型）…")
                                .clearable()
                                .w_fill();
                        });
                        let candidate = self.custom_model_input.trim().to_string();
                        if ui
                            .button("+ 添加自定义模型")
                            .outline()
                            .disabled(candidate.is_empty())
                            .clicked()
                        {
                            let mut next = snap.custom_models.clone();
                            if !next.iter().any(|m| m == &candidate) {
                                next.push(candidate);
                                next_custom_models = Some(next);
                            }
                            self.custom_model_input.clear();
                        }
                    });
                }
            });

            hairline_h(ui, p);

            let groups = build_variant_groups(&snap.models);
            let q = self.search_query.trim().to_ascii_lowercase();
            let filtering = !q.is_empty() || self.cap_filter != ModelCapabilityFilter::All || self.only_enabled;
            let visible: Vec<(usize, Vec<usize>, bool)> = groups
                .iter()
                .enumerate()
                .filter_map(|(gi, g)| {
                    let base_ok = self.matches_visible(&g.base, &q);
                    let v_hits: Vec<usize> = g.variants.iter().enumerate().filter(|(_, v)| self.matches_visible(v, &q)).map(|(i, _)| i).collect();
                    if !base_ok && v_hits.is_empty() {
                        return None;
                    }
                    let expanded = filtering || self.expanded_models.contains(&g.base.id);
                    let variants = if filtering && !v_hits.is_empty() { v_hits } else if expanded { (0..g.variants.len()).collect() } else { Vec::new() };
                    Some((gi, variants, expanded))
                })
                .collect();

            scroll_column(ui).px(24.0).py(14.0).gap(10.0).show(|ui| {
                if snap.refreshing && snap.models.is_empty() {
                    tonal_section(ui, p).p(20.0).show(|ui| {
                        mount_gated_shimmer(ui, p, "正在获取模型列表…", true, true);
                    });
                } else if snap.models.is_empty() {
                    let is_unconfigured = snap.fetch_status == Some(ProviderModelFetchStatus::Unconfigured);
                    let msg = match snap.fetch_status {
                        Some(ProviderModelFetchStatus::Unconfigured) => format!("请先在「密钥与接入」中为 {} 添加 API 密钥或完成账号登录，之后自动同步模型列表。", snap.active_provider_name),
                        Some(ProviderModelFetchStatus::Unsupported) => "该供应商未提供在线模型列表，可在「路由与转发」中直接填写模型名称创建路线。".into(),
                        _ => "暂无模型列表数据，可点击右上角「刷新列表」重新获取。".into(),
                    };
                    tonal_section(ui, p).p(20.0).gap(10.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &msg);
                        if is_unconfigured && ui.button("去添加密钥").primary().clicked() {
                            action = Some(ModelsTabAction::GotoKeysTab);
                        }
                    });
                } else if visible.is_empty() {
                    tonal_section(ui, p).p(20.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "没有符合当前搜索或能力筛选条件的模型。");
                    });
                } else {
                    let total_groups = visible.len();
                    let row_limit = if self.show_all_models { usize::MAX } else { MAX_VISIBLE_MODEL_ROWS };
                    let (mut rendered_rows, mut truncated, mut first_row) = (0usize, false, true);
                    tonal_section(ui, p).clip_rounded_fit().show(|ui| {
                        for (gi, variant_indices, expanded) in visible {
                            if rendered_rows >= row_limit {
                                truncated = true;
                                break;
                            }
                            let Some(group) = groups.get(gi) else { continue; };
                            if !first_row {
                                hairline_h(ui, p);
                            }
                            first_row = false;
                            rendered_rows += 1;
                            let base_title = desktop_model::model_names::item_title(&group.base).into_owned();
                            let base_sub = (base_title != group.base.id).then_some(group.base.id.as_str());
                            let (toggled, expand_clicked, remove_custom) = self.render_model_row(
                                ui,
                                p,
                                snap,
                                &group.base,
                                ModelRowView {
                                    hover_bg,
                                    title: &base_title,
                                    subtitle: base_sub,
                                    variant_count: group.variants.len(),
                                    expandable: (!group.variants.is_empty()).then_some(expanded),
                                    indent: 0.0,
                                },
                            );
                            selection_dirty |= toggled;
                            if remove_custom {
                                let mut next = snap.custom_models.clone();
                                next.retain(|id| id != &group.base.id);
                                next_custom_models = Some(next);
                            }
                            if expand_clicked && !self.expanded_models.remove(&group.base.id) {
                                self.expanded_models.insert(group.base.id.clone());
                            }
                            for vi in variant_indices {
                                if rendered_rows >= row_limit {
                                    truncated = true;
                                    break;
                                }
                                let Some(v) = group.variants.get(vi) else { continue; };
                                hairline_h(ui, p);
                                rendered_rows += 1;
                                let provider = variant_provider_label(v)
                                    .or(v.provider_slug.as_deref())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| desktop_model::model_names::item_title(v).into_owned());
                                let sub = (provider != v.id).then_some(v.id.as_str());
                                let (v_toggled, _, v_remove) = self.render_model_row(
                                    ui,
                                    p,
                                    snap,
                                    v,
                                    ModelRowView { hover_bg, title: &provider, subtitle: sub, variant_count: 0, expandable: None, indent: 16.0 },
                                );
                                selection_dirty |= v_toggled;
                                if v_remove {
                                    let mut next = snap.custom_models.clone();
                                    next.retain(|id| id != &v.id);
                                    next_custom_models = Some(next);
                                }
                            }
                        }
                        if truncated || (self.show_all_models && total_groups > MAX_VISIBLE_MODEL_ROWS) {
                            hairline_h(ui, p);
                            ui.row().w_fill().px(16.0).py(10.0).items_center().justify_center().gap(10.0).show(|ui| {
                                if truncated {
                                    label(ui, type_scale::CAPTION, p.text_secondary, format!("已显示前 {rendered_rows} 行（共 {total_groups} 组）"));
                                    if ui.button(format!("显示全部（{total_groups} 组）")).ghost().clicked() {
                                        self.show_all_models = true;
                                    }
                                } else if ui.button("收起超出部分").ghost().clicked() {
                                    self.show_all_models = false;
                                }
                            });
                        }
                    });
                }
            });
        });

        if let Some(models) = next_custom_models {
            let _ = tx.send(Command::UpdateProviderCustomModels(
                UpdateProviderCustomModelsRequest {
                    plugin_id: snap.plugin_id.clone(),
                    provider_id: snap.active_provider_id.clone(),
                    models,
                },
            ));
        }
        if selection_dirty {
            self.persist_selection(tx, snap);
        }
        action
    }
}

pub fn build_models_tab_snapshot(
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> ModelsTabSnapshot {
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());
    let active_pid = active_var
        .map(|v| v.cap.provider_id.clone())
        .unwrap_or_else(|| active_provider_id.into());
    let active_name = active_var
        .map(|v| {
            if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            }
        })
        .unwrap_or_else(|| group.title.clone());
    let provider_protocols = active_var
        .map(|v| {
            v.cap
                .protocols
                .iter()
                .map(|p| desktop_model::agent_sync::normalize_protocol(p))
                .collect()
        })
        .unwrap_or_default();
    let entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    ModelsTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        active_provider_name: active_name,
        provider_protocols,
        models: entry.map(|e| e.models.clone()).unwrap_or_default(),
        custom_models: entry.map(|e| e.custom_models.clone()).unwrap_or_default(),
        selection_mode: entry
            .map(|e| e.selection_mode.clone())
            .unwrap_or_else(|| "all".into()),
        fetch_status: entry.map(|e| e.status),
        fetch_error: entry.and_then(|e| e.error.clone()),
        refreshing: live.provider_models_refreshing,
    }
}
