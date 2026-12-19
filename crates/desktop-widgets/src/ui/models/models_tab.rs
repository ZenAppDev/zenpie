use super::capabilities::{
    ModelCapabilityFilter, model_has_image_gen, model_has_reasoning, model_has_video_gen,
    model_has_vision, model_has_web_search,
};
use super::catalog::ProviderBrandGroup;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_text, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{
    compute_model_selection_request, format_context_tokens, format_protocol_name, sheet_error_box,
};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::state::LiveMatrix;
use cpui::{Align, Ui};
use cpui_icons::IconName;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem};

#[derive(Clone, PartialEq)]
pub struct ModelsTabSnapshot {
    pub group_key: String,
    pub plugin_id: String,
    pub active_provider_id: String,
    pub active_provider_name: String,
    pub provider_protocols: BTreeSet<String>,
    pub models: Vec<ProviderModelItem>,
    pub selection_mode: String,
    pub fetch_status: Option<ProviderModelFetchStatus>,
    pub fetch_error: Option<String>,
    pub refreshing: bool,
}

pub enum ModelsTabAction {
    GotoKeysTab,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelVariantGroup {
    pub base: ProviderModelItem,
    pub variants: Vec<ProviderModelItem>,
}

fn is_provider_slug(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn variant_identity(m: &ProviderModelItem, known_ids: &BTreeSet<&str>) -> Option<(String, String)> {
    let known_label = |m: &ProviderModelItem, slug: &str| {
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
            .unwrap_or(slug)
            .to_string()
    };
    if let Some(slug) = m
        .provider_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| is_provider_slug(s))
    {
        let suffix = format!(":{slug}");
        if let Some(base) = m.id.strip_suffix(&suffix)
            && known_ids.contains(base)
        {
            return Some((base.to_string(), known_label(m, slug)));
        }
    }
    let (base, slug) = m.id.rsplit_once(':')?;
    if !is_provider_slug(slug) || !base.contains('/') || !known_ids.contains(base) {
        return None;
    }
    Some((base.to_string(), known_label(m, slug)))
}

pub fn build_variant_groups(models: &[ProviderModelItem]) -> Vec<ModelVariantGroup> {
    let known: BTreeSet<&str> = models.iter().map(|m| m.id.as_str()).collect();
    let mut variants_by_base: BTreeMap<String, Vec<(String, ProviderModelItem)>> = BTreeMap::new();
    let mut bases: Vec<&ProviderModelItem> = Vec::new();
    for m in models {
        match variant_identity(m, &known) {
            Some((base, label)) if base != m.id => {
                variants_by_base
                    .entry(base)
                    .or_default()
                    .push((label, m.clone()));
            }
            _ => bases.push(m),
        }
    }
    bases.sort_by_key(|m| {
        (
            crate::model_names::item_title(m).trim().to_lowercase(),
            m.id.clone(),
        )
    });
    let mut groups = Vec::with_capacity(bases.len());
    for base in bases {
        let mut variants = variants_by_base.remove(&base.id).unwrap_or_default();
        variants.sort_by_key(|(provider, m)| (provider.to_lowercase(), m.id.clone()));
        groups.push(ModelVariantGroup {
            base: base.clone(),
            variants: variants.into_iter().map(|(_, m)| m).collect(),
        });
    }
    groups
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
    pub expanded_models: BTreeSet<String>,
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
        let catalog_changed =
            self.last_models != snap.models || self.last_selection_mode != snap.selection_mode;

        if target_changed || catalog_changed {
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
                self.expanded_models.clear();
            }
            self.last_group_key = snap.group_key.clone();
            self.last_provider_id = snap.active_provider_id.clone();
            self.last_models = snap.models.clone();
            self.last_selection_mode = snap.selection_mode.clone();
            self.initialized = true;
        }
    }

    pub fn persist_selection(&self, tx: &UnboundedSender<Command>, snap: &ModelsTabSnapshot) {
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

    pub fn matches_scope_filter(&self, m: &ProviderModelItem, q: &str) -> bool {
        let cap_ok = match self.cap_filter {
            ModelCapabilityFilter::All => true,
            ModelCapabilityFilter::Enabled => self.enabled_set.contains(&m.id),
            ModelCapabilityFilter::Reasoning => model_has_reasoning(m),
            ModelCapabilityFilter::Vision => model_has_vision(m),
            ModelCapabilityFilter::ImageGen => model_has_image_gen(m),
            ModelCapabilityFilter::VideoGen => model_has_video_gen(m),
            ModelCapabilityFilter::WebSearch => model_has_web_search(m),
        };
        if !cap_ok {
            return false;
        }
        if q.is_empty() {
            return true;
        }
        crate::model_names::matches_search(m, q)
            || m.owned_by
                .as_deref()
                .is_some_and(|o| o.to_ascii_lowercase().contains(q))
            || m.provider_slug
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains(q))
            || m.provider_name
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains(q))
    }

    fn matches_visible(&self, m: &ProviderModelItem, q: &str) -> bool {
        (!self.only_enabled || self.enabled_set.contains(&m.id)) && self.matches_scope_filter(m, q)
    }

    pub fn batch_target_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| self.matches_scope_filter(m, &q))
            .map(|(idx, _)| idx)
            .collect()
    }

    pub fn apply_batch_enabled(&mut self, models: &[ProviderModelItem], enable: bool) -> bool {
        let mut changed = false;
        for idx in self.batch_target_indices(models) {
            let Some(m) = models.get(idx) else {
                continue;
            };
            if enable {
                if self.enabled_set.insert(m.id.clone()) {
                    changed = true;
                }
            } else if self.enabled_set.remove(&m.id) {
                changed = true;
            }
        }
        changed
    }

    pub fn filtered_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| self.matches_visible(m, &q))
            .map(|(idx, _)| idx)
            .collect()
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
                let norm = crate::agent_sync::normalize_protocol(proto);
                !snap.provider_protocols.contains(&norm)
            })
            .map(|proto| format_protocol_name(proto))
            .take(2)
            .collect();
        ui.row().items_center().gap(8.0).children(|ui| {
            ui.row().min_w(68.0).items_center().children(|ui| {
                if let Some(ctx_str) = &ctx_tag {
                    subtle_pill(ui, p, ctx_str);
                }
            });
            ui.row()
                .min_w(168.0)
                .items_center()
                .flex_wrap()
                .gap(5.0)
                .children(|ui| {
                    if model_has_image_gen(m) {
                        info_pill(ui, p, "图像生成");
                    }
                    if model_has_video_gen(m) {
                        info_pill(ui, p, "视频生成");
                    }
                    if model_has_reasoning(m) {
                        subtle_pill(ui, p, "深度思考");
                    }
                    if model_has_vision(m) {
                        subtle_pill(ui, p, "视觉理解");
                    }
                    if model_has_web_search(m) {
                        subtle_pill(ui, p, "联网搜索");
                    }
                    for proto_lbl in &distinct_protos {
                        subtle_pill(ui, p, *proto_lbl);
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
    ) -> (bool, bool) {
        let ModelRowView {
            hover_bg,
            title,
            subtitle,
            variant_count,
            expandable,
            indent,
        } = view;
        let mut is_on = self.enabled_set.contains(&m.id);
        let mut toggled = false;
        let mut expand_clicked = false;
        ui.key(&m.id, |ui| {
            ui.row()
                .w_fill()
                .min_h(52.0)
                .px(16.0)
                .py(10.0)
                .hover(|h| h.bg(hover_bg))
                .items_center()
                .justify_between()
                .gap(14.0)
                .children(|ui| {
                    let title_builder = ui.row().w_fill().min_w(140.0).items_center().gap(8.0);
                    let (_, title_resp) = title_builder.children_with_response(|ui| {
                        if indent > 0.0 {
                            ui.row().w(indent);
                        }
                        if let Some(expanded) = expandable {
                            ui.icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(14.0)
                            .text_color(c(p.text_secondary));
                        }
                        ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    if is_on {
                                        p.text_primary
                                    } else {
                                        p.text_secondary
                                    },
                                    title,
                                )
                                .font_weight(weight(if is_on { 600 } else { 500 }))
                                .truncate();
                                if variant_count > 0 {
                                    subtle_pill(ui, p, format!("{variant_count} 个供应商"));
                                }
                            });
                            if let Some(sub) = subtitle {
                                mono_text(ui, p.text_tertiary, sub).truncate();
                            }
                        });
                    });
                    if expandable.is_some() {
                        pointer_on_hover(ui, &title_resp);
                        if title_resp.clicked() {
                            expand_clicked = true;
                        }
                    }

                    Self::render_model_pills(ui, p, snap, m);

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
        (toggled, expand_clicked)
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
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

        let mut action: Option<ModelsTabAction> = None;
        let mut selection_dirty = false;

        ui.column().fill().children(|ui| {
            ui.column()
                .w_fill()
                .px(24.0)
                .pt(14.0)
                .pb(10.0)
                .gap(10.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row().w_fill().max_w(340.0).children(|ui| {
                                ui.text_input(&mut self.search_query)
                                    .placeholder("搜索模型名称、ID 或供应商…")
                                    .icon(IconName::Search)
                                    .clearable()
                                    .w_fill();
                            });

                            ui.row().items_center().gap(8.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    format!("已启用 {enabled_count} / {total}"),
                                );
                                if let Some(idx) = segmented_control(
                                    ui,
                                    p,
                                    &["全部", "已启用"],
                                    usize::from(self.only_enabled),
                                ) {
                                    self.only_enabled = idx == 1;
                                }
                                if ui
                                    .button("刷新列表")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .icon_only()
                                    .tooltip(if snap.refreshing {
                                        "正在刷新当前供应商模型列表…"
                                    } else {
                                        "刷新当前供应商模型列表"
                                    })
                                    .disabled(snap.refreshing)
                                    .clicked()
                                {
                                    let _ = tx.send(Command::RefreshProviderModels {
                                        plugin_id: Some(snap.plugin_id.clone()),
                                        provider_id: Some(snap.active_provider_id.clone()),
                                        sync_routes: true,
                                    });
                                }
                            });
                        });

                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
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
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container
                                        }))
                                        .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                if active {
                                                    p.accent_text
                                                } else {
                                                    p.text_secondary
                                                },
                                                cap.label(),
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        self.cap_filter = cap;
                                    }
                                }
                            });

                            let batch_targets = self.batch_target_indices(&snap.models);
                            let batch_total = batch_targets.len();
                            let batch_enabled = batch_targets
                                .iter()
                                .filter(|&&idx| {
                                    snap.models
                                        .get(idx)
                                        .is_some_and(|m| self.enabled_set.contains(&m.id))
                                })
                                .count();
                            let batch_disabled = batch_total == 0;
                            let can_enable_all = !batch_disabled && batch_enabled < batch_total;
                            let can_disable_all = !batch_disabled && batch_enabled > 0;
                            let is_filtered_scope = batch_total < total;

                            let batch_trigger = ui
                                .button("批量操作 ▾")
                                .outline()
                                .disabled(batch_disabled)
                                .tooltip(if is_filtered_scope {
                                    "对当前筛选结果执行批量启用或停用"
                                } else {
                                    "批量启用或停用当前供应商模型"
                                })
                                .response();
                            if !batch_disabled {
                                ui.dropdown_menu(&batch_trigger)
                                    .align(Align::End)
                                    .children(|ui| {
                                        if ui
                                            .menu_item("全部启用")
                                            .disabled(!can_enable_all)
                                            .clicked()
                                            && self.apply_batch_enabled(&snap.models, true)
                                        {
                                            selection_dirty = true;
                                        }
                                        if ui
                                            .menu_item("全部停用")
                                            .disabled(!can_disable_all)
                                            .clicked()
                                            && self.apply_batch_enabled(&snap.models, false)
                                        {
                                            selection_dirty = true;
                                        }
                                    });
                            }
                        });

                    if let Some(err) = &snap.fetch_error {
                        sheet_error_box(ui, p, err);
                    }
                });

            hairline_h(ui, p);

            let groups = build_variant_groups(&snap.models);
            let q = self.search_query.trim().to_ascii_lowercase();
            let filtering = !q.is_empty()
                || self.cap_filter != ModelCapabilityFilter::All
                || self.only_enabled;
            let visible: Vec<(usize, Vec<usize>, bool)> = groups
                .iter()
                .enumerate()
                .filter_map(|(gi, g)| {
                    let base_visible = self.matches_visible(&g.base, &q);
                    let variant_hits: Vec<usize> = g
                        .variants
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| self.matches_visible(v, &q))
                        .map(|(vi, _)| vi)
                        .collect();
                    if !base_visible && variant_hits.is_empty() {
                        return None;
                    }
                    let expanded = filtering || self.expanded_models.contains(&g.base.id);
                    let variants = if filtering && !variant_hits.is_empty() {
                        variant_hits
                    } else if expanded {
                        (0..g.variants.len()).collect()
                    } else {
                        Vec::new()
                    };
                    Some((gi, variants, expanded))
                })
                .collect();

            scroll_column(ui).px(24.0).py(14.0).gap(10.0).children(|ui| {
                if snap.refreshing && snap.models.is_empty() {
                    tonal_section(ui, p).p(20.0).children(|ui| {
                        mount_gated_shimmer(ui, p, "正在获取模型列表…", true, true);
                    });
                } else if snap.models.is_empty() {
                    let is_unconfigured =
                        snap.fetch_status == Some(ProviderModelFetchStatus::Unconfigured);
                    let empty_msg = match snap.fetch_status {
                        Some(ProviderModelFetchStatus::Unconfigured) => format!(
                            "请先在「密钥与接入」中为 {} 添加 API 密钥或完成账号登录，之后自动同步模型列表。",
                            snap.active_provider_name
                        ),
                        Some(ProviderModelFetchStatus::Unsupported) => {
                            "该供应商未提供在线模型列表，可在「路由与转发」中直接填写模型名称创建路线。"
                                .to_string()
                        }
                        _ => "暂无模型列表数据，可点击右上角「刷新列表」重新获取。".to_string(),
                    };
                    tonal_section(ui, p).p(20.0).gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &empty_msg);
                        if is_unconfigured && ui.button("去添加密钥").primary().clicked() {
                            action = Some(ModelsTabAction::GotoKeysTab);
                        }
                    });
                } else if visible.is_empty() {
                    tonal_section(ui, p).p(20.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "没有符合当前搜索或能力筛选条件的模型。",
                        );
                    });
                } else {
                    tonal_section(ui, p).children(|ui| {
                        let mut first_row = true;
                        for (gi, variant_indices, expanded) in visible {
                            let Some(group) = groups.get(gi) else {
                                continue;
                            };
                            if !first_row {
                                hairline_h(ui, p);
                            }
                            first_row = false;
                            let base_title = crate::model_names::item_title(&group.base).into_owned();
                            let base_subtitle =
                                (base_title != group.base.id).then_some(group.base.id.as_str());
                            let has_variants = !group.variants.is_empty();
                            let (toggled, expand_clicked) = self.render_model_row(
                                ui,
                                p,
                                snap,
                                &group.base,
                                ModelRowView {
                                    hover_bg,
                                    title: &base_title,
                                    subtitle: base_subtitle,
                                    variant_count: group.variants.len(),
                                    expandable: has_variants.then_some(expanded),
                                    indent: 0.0,
                                },
                            );
                            if toggled {
                                selection_dirty = true;
                            }
                            if expand_clicked {
                                if self.expanded_models.contains(&group.base.id) {
                                    self.expanded_models.remove(&group.base.id);
                                } else {
                                    self.expanded_models.insert(group.base.id.clone());
                                }
                            }
                            for vi in variant_indices {
                                let Some(v) = group.variants.get(vi) else {
                                    continue;
                                };
                                hairline_h(ui, p);
                                let provider = v
                                    .provider_name
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .or_else(|| {
                                        v.name
                                            .rsplit_once(" · ")
                                            .map(|(_, p)| p.trim())
                                            .filter(|p| !p.is_empty())
                                    })
                                    .or(v.provider_slug.as_deref())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| {
                                        crate::model_names::item_title(v).into_owned()
                                    });
                                let subtitle =
                                    (provider != v.id).then_some(v.id.as_str());
                                let (toggled, _) = self.render_model_row(
                                    ui,
                                    p,
                                    snap,
                                    v,
                                    ModelRowView {
                                        hover_bg,
                                        title: &provider,
                                        subtitle,
                                        variant_count: 0,
                                        expandable: None,
                                        indent: 16.0,
                                    },
                                );
                                if toggled {
                                    selection_dirty = true;
                                }
                            }
                        }
                    });
                }
            });
        });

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
        .unwrap_or_else(|| active_provider_id.to_string());
    let active_name = active_var
        .map(|v| {
            if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            }
        })
        .unwrap_or_else(|| group.title.clone());

    let provider_protocols: BTreeSet<String> = active_var
        .map(|v| {
            v.cap
                .protocols
                .iter()
                .map(|p| crate::agent_sync::normalize_protocol(p))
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
        selection_mode: entry
            .map(|e| e.selection_mode.clone())
            .unwrap_or_else(|| "all".into()),
        fetch_status: entry.map(|e| e.status),
        fetch_error: entry.and_then(|e| e.error.clone()),
        refreshing: live.provider_models_refreshing,
    }
}
