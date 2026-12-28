use super::capabilities::{
    ModelCapabilityFilter, model_has_image_gen, model_has_reasoning, model_has_video_gen,
    model_has_vision, model_has_web_search,
};
use super::catalog::ProviderBrandGroup;
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, filter_chip, hairline_h, info_pill, label, mono_text,
    pointer_on_hover, scroll_column, segmented_control, state_layer_hover, subtle_pill,
    tonal_section, weight,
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
const VENDOR_GROUP_MIN_GROUPS: usize = 12;
const VENDOR_GROUP_MIN_MODELS: usize = 20;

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

struct VisibleGroup {
    group_idx: usize,
    show_base: bool,
    variants: Vec<usize>,
    provider_toggle: Option<ProviderToggleChip>,
}

struct VendorSection {
    key: String,
    label: String,
    rank: u8,
    groups: Vec<VisibleGroup>,
    model_count: usize,
    enabled_count: usize,
}

#[derive(Clone, Copy)]
struct ProviderToggleChip {
    total: usize,
    enabled: usize,
    expanded: bool,
    interactive: bool,
}

struct ModelRowView<'a> {
    hover_bg: cpui::Color,
    title: &'a str,
    subtitle: Option<&'a str>,
    provider_toggle: Option<ProviderToggleChip>,
    is_child: bool,
}

struct RenderListCtx {
    hover_bg: cpui::Color,
    row_limit: usize,
    rendered_rows: usize,
    truncated: bool,
    first_row: bool,
    selection_dirty: bool,
    next_custom_models: Option<Vec<String>>,
}

impl RenderListCtx {
    fn new(hover_bg: cpui::Color, show_all_models: bool) -> Self {
        Self {
            hover_bg,
            row_limit: if show_all_models {
                usize::MAX
            } else {
                MAX_VISIBLE_MODEL_ROWS
            },
            rendered_rows: 0,
            truncated: false,
            first_row: true,
            selection_dirty: false,
            next_custom_models: None,
        }
    }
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

fn humanize_vendor_slug(raw: &str) -> String {
    raw.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            if part.eq_ignore_ascii_case("ai")
                || part.eq_ignore_ascii_case("llm")
                || part.eq_ignore_ascii_case("ml")
            {
                part.to_ascii_uppercase()
            } else {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn canonical_vendor(m: &ProviderModelItem, active_provider_id: &str) -> (String, String, u8) {
    let raw =
        m.id.split_once('/')
            .map(|(prefix, _)| prefix.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                m.owned_by
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| {
                        !s.is_empty()
                            && !s.eq_ignore_ascii_case(active_provider_id)
                            && !matches!(
                                s.as_str(),
                                "system" | "user" | "organization-owner" | "zenmux" | "openrouter"
                            )
                    })
            })
            .unwrap_or_else(|| "other".into());

    match raw.as_str() {
        "anthropic" => ("anthropic".into(), "Anthropic".into(), 0),
        "openai" => ("openai".into(), "OpenAI".into(), 1),
        "google" => ("google".into(), "Google".into(), 2),
        "deepseek" => ("deepseek".into(), "DeepSeek".into(), 3),
        "x-ai" | "xai" => ("x-ai".into(), "xAI".into(), 4),
        "qwen" | "alibaba" => ("qwen".into(), "Qwen".into(), 5),
        "z-ai" | "zai" | "zhipu" | "zhipuai" | "bigmodel" => ("z-ai".into(), "Z.AI".into(), 6),
        "moonshot" | "moonshotai" | "kimi" => ("moonshot".into(), "Moonshot".into(), 7),
        "minimax" => ("minimax".into(), "MiniMax".into(), 8),
        "bytedance" | "bytedance-seed" | "doubao" | "volcengine" => {
            ("bytedance".into(), "ByteDance".into(), 9)
        }
        "meta" | "meta-llama" => ("meta".into(), "Meta".into(), 10),
        "mistral" | "mistralai" => ("mistral".into(), "Mistral".into(), 11),
        "xiaomi" | "mimo" => ("xiaomi".into(), "Xiaomi".into(), 12),
        "stepfun" => ("stepfun".into(), "StepFun".into(), 13),
        "cohere" => ("cohere".into(), "Cohere".into(), 14),
        "nvidia" => ("nvidia".into(), "NVIDIA".into(), 15),
        "microsoft" => ("microsoft".into(), "Microsoft".into(), 16),
        "amazon" => ("amazon".into(), "Amazon".into(), 17),
        "perplexity" => ("perplexity".into(), "Perplexity".into(), 18),
        "bfl" | "black-forest-labs" => ("black-forest-labs".into(), "Black Forest Labs".into(), 19),
        "baidu" => ("baidu".into(), "Baidu".into(), 20),
        "tencent" => ("tencent".into(), "Tencent".into(), 21),
        "kuaishou" | "kling" => ("kuaishou".into(), "Kuaishou".into(), 22),
        "01-ai" => ("01-ai".into(), "01.AI".into(), 23),
        "inclusionai" => ("inclusionai".into(), "InclusionAI".into(), 24),
        "openbmb" => ("openbmb".into(), "OpenBMB".into(), 25),
        "other" => ("other".into(), "其他".into(), 255),
        _ => {
            let label = humanize_vendor_slug(&raw);
            (raw, label, 100)
        }
    }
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
    pub expanded_vendors: BTreeSet<String>,
    pub show_all_models: bool,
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
            let models_just_loaded = self.last_models.is_empty() && !snap.models.is_empty();
            if target_changed {
                self.cap_filter = ModelCapabilityFilter::All;
                self.only_enabled = false;
                self.custom_model_input.clear();
                self.expanded_vendors.clear();
                self.show_all_models = false;
            }
            if target_changed || models_just_loaded {
                self.expanded_models = build_variant_groups(&snap.models)
                    .into_iter()
                    .filter(|g| g.variants.iter().any(|v| v.enabled))
                    .map(|g| g.base.id)
                    .collect();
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

    fn build_visible_sections(
        &self,
        groups: &[ModelVariantGroup],
        active_provider_id: &str,
        q: &str,
    ) -> Vec<VendorSection> {
        let active_filter = !q.is_empty() || self.cap_filter != ModelCapabilityFilter::All;
        let mut by_vendor: BTreeMap<String, VendorSection> = BTreeMap::new();

        for (gi, g) in groups.iter().enumerate() {
            let base_ok = self.matches_visible(&g.base, q);
            let v_hits: Vec<usize> = g
                .variants
                .iter()
                .enumerate()
                .filter(|(_, v)| self.matches_visible(v, q))
                .map(|(i, _)| i)
                .collect();
            if !base_ok && v_hits.is_empty() {
                continue;
            }

            let enabled_variants = g
                .variants
                .iter()
                .filter(|v| self.enabled_set.contains(&v.id))
                .count();
            let group_enabled =
                usize::from(self.enabled_set.contains(&g.base.id)) + enabled_variants;

            let visible_group = if self.only_enabled {
                VisibleGroup {
                    group_idx: gi,
                    show_base: base_ok,
                    variants: v_hits,
                    provider_toggle: None,
                }
            } else if !base_ok {
                VisibleGroup {
                    group_idx: gi,
                    show_base: true,
                    variants: v_hits,
                    provider_toggle: (!g.variants.is_empty()).then_some(ProviderToggleChip {
                        total: g.variants.len(),
                        enabled: enabled_variants,
                        expanded: true,
                        interactive: false,
                    }),
                }
            } else {
                let expanded = self.expanded_models.contains(&g.base.id);
                let variants = if !expanded {
                    Vec::new()
                } else if active_filter && !v_hits.is_empty() {
                    v_hits
                } else if self.cap_filter == ModelCapabilityFilter::All {
                    (0..g.variants.len()).collect()
                } else {
                    v_hits
                };
                VisibleGroup {
                    group_idx: gi,
                    show_base: true,
                    variants,
                    provider_toggle: (!g.variants.is_empty()).then_some(ProviderToggleChip {
                        total: g.variants.len(),
                        enabled: enabled_variants,
                        expanded,
                        interactive: true,
                    }),
                }
            };

            let (key, label, rank) = canonical_vendor(&g.base, active_provider_id);
            let entry = by_vendor
                .entry(key.clone())
                .or_insert_with(|| VendorSection {
                    key,
                    label,
                    rank,
                    groups: Vec::new(),
                    model_count: 0,
                    enabled_count: 0,
                });
            entry.model_count += if self.only_enabled {
                usize::from(visible_group.show_base) + visible_group.variants.len()
            } else {
                1
            };
            entry.enabled_count += group_enabled;
            entry.groups.push(visible_group);
        }

        let mut sections: Vec<VendorSection> = by_vendor.into_values().collect();
        sections.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then_with(|| {
                    a.label
                        .to_ascii_lowercase()
                        .cmp(&b.label.to_ascii_lowercase())
                })
                .then_with(|| a.key.cmp(&b.key))
        });
        sections
    }

    fn render_provider_toggle_chip(
        ui: &mut Ui<'_>,
        p: &Palette,
        hover_bg: cpui::Color,
        toggle: ProviderToggleChip,
    ) {
        let accented = toggle.enabled > 0;
        let text = if accented {
            format!("{}/{} 供应商", toggle.enabled, toggle.total)
        } else {
            format!("{} 个供应商", toggle.total)
        };
        let fg = if accented {
            p.on_primary_container
        } else {
            p.text_secondary
        };
        let bg = if accented {
            p.primary_container
        } else {
            p.surface_container_high
        };
        ui.row()
            .h(22.0)
            .px(8.0)
            .gap(4.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(bg))
            .when(accented, |r| {
                r.border(
                    1.0,
                    c_alpha(p.accent, if p.is_dark() { 0.42 } else { 0.24 }),
                )
            })
            .when(toggle.interactive && !accented, |r| {
                r.hover(|h| h.bg(hover_bg))
            })
            .items_center()
            .show(|ui| {
                ui.text(text)
                    .text_size(11.5)
                    .font_weight(weight(if accented { 600 } else { 500 }))
                    .line_height(15.0)
                    .text_color(c(fg))
                    .truncate();
                if toggle.interactive {
                    ui.icon(if toggle.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(11.0)
                    .text_color(c(fg));
                }
            });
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
        let caps = [
            (model_has_image_gen(m), "图像生成", true),
            (model_has_video_gen(m), "视频生成", true),
            (model_has_reasoning(m), "深度思考", false),
            (model_has_vision(m), "视觉理解", false),
            (model_has_web_search(m), "联网搜索", false),
        ];
        let cap_count = caps.iter().filter(|(on, _, _)| *on).count();
        let proto_limit = if cap_count > 0 { 1 } else { 2 };
        let mut distinct_protos: Vec<&'static str> = Vec::new();
        for proto in &m.protocols {
            let norm = desktop_model::agent_sync::normalize_protocol(proto);
            if snap.provider_protocols.contains(&norm) {
                continue;
            }
            let lbl = format_protocol_name(proto);
            if lbl != "兼容接口" && !distinct_protos.contains(&lbl) {
                distinct_protos.push(lbl);
                if distinct_protos.len() >= proto_limit {
                    break;
                }
            }
        }
        ui.row().items_center().gap(10.0).show(|ui| {
            if cap_count > 0 || !distinct_protos.is_empty() {
                ui.row().items_center().justify_end().gap(4.0).show(|ui| {
                    for (on, lbl, is_info) in caps {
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
            }
            ui.row().w(58.0).items_center().justify_end().show(|ui| {
                if let Some(ctx_str) = &ctx_tag {
                    subtle_pill(ui, p, ctx_str);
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
        let child_bg = c_alpha(
            p.surface_container_high,
            if p.is_dark() { 0.34 } else { 0.42 },
        );
        let interactive_toggle = view.provider_toggle.is_some_and(|t| t.interactive);
        let (mut toggled, mut expand_clicked, mut remove_custom) = (false, false, false);
        ui.key(&m.id, |ui| {
            ui.row()
                .w_fill()
                .min_h(48.0)
                .px(16.0)
                .py(9.0)
                .when(view.is_child, |r| r.bg(child_bg))
                .hover(|h| h.bg(view.hover_bg))
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    let (_, title_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(140.0)
                        .items_center()
                        .gap(10.0)
                        .show_with_response(|ui| {
                            if view.is_child {
                                ui.row().w(6.0);
                                ui.row().w(2.0).h(26.0).rounded_full().bg(c(if is_on {
                                    p.accent
                                } else {
                                    p.hairline
                                }));
                            }
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                ui.row().min_w(0.0).items_center().gap(6.0).show(|ui| {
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
                                    if let Some(toggle) = view.provider_toggle {
                                        Self::render_provider_toggle_chip(
                                            ui,
                                            p,
                                            view.hover_bg,
                                            toggle,
                                        );
                                    }
                                });
                                if let Some(sub) = view.subtitle {
                                    mono_text(ui, p.text_tertiary, sub).truncate();
                                }
                            });
                        });
                    if interactive_toggle {
                        pointer_on_hover(ui, &title_resp);
                        expand_clicked = title_resp.clicked();
                    }
                    ui.row().items_center().gap(10.0).show(|ui| {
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
        });
        (toggled, expand_clicked, remove_custom)
    }

    fn render_group_rows(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &ModelsTabSnapshot,
        group: &ModelVariantGroup,
        vg: &VisibleGroup,
        ctx: &mut RenderListCtx,
    ) {
        let base_title = desktop_model::model_names::item_title(&group.base).into_owned();
        if vg.show_base {
            if ctx.rendered_rows >= ctx.row_limit {
                ctx.truncated = true;
                return;
            }
            if !ctx.first_row {
                hairline_h(ui, p);
            }
            ctx.first_row = false;
            ctx.rendered_rows += 1;
            let base_sub = (base_title != group.base.id).then_some(group.base.id.as_str());
            let (toggled, expand_clicked, remove_custom) = self.render_model_row(
                ui,
                p,
                snap,
                &group.base,
                ModelRowView {
                    hover_bg: ctx.hover_bg,
                    title: &base_title,
                    subtitle: base_sub,
                    provider_toggle: vg.provider_toggle,
                    is_child: false,
                },
            );
            ctx.selection_dirty |= toggled;
            if remove_custom {
                let mut next = ctx
                    .next_custom_models
                    .clone()
                    .unwrap_or_else(|| snap.custom_models.clone());
                next.retain(|id| id != &group.base.id);
                ctx.next_custom_models = Some(next);
            }
            if expand_clicked && !self.expanded_models.remove(&group.base.id) {
                self.expanded_models.insert(group.base.id.clone());
            }
        }
        for &vi in &vg.variants {
            if ctx.rendered_rows >= ctx.row_limit {
                ctx.truncated = true;
                return;
            }
            let Some(v) = group.variants.get(vi) else {
                continue;
            };
            if !ctx.first_row {
                hairline_h(ui, p);
            }
            ctx.first_row = false;
            ctx.rendered_rows += 1;
            let title = if vg.show_base {
                variant_provider_label(v)
                    .or(v.provider_slug.as_deref())
                    .map(str::to_string)
                    .unwrap_or_else(|| desktop_model::model_names::item_title(v).into_owned())
            } else {
                let full = desktop_model::model_names::item_title(v).into_owned();
                if full == v.id {
                    variant_provider_label(v)
                        .or(v.provider_slug.as_deref())
                        .map(|prov| format!("{base_title} · {prov}"))
                        .unwrap_or(full)
                } else {
                    full
                }
            };
            let sub = (title != v.id).then_some(v.id.as_str());
            let (v_toggled, _, v_remove) = self.render_model_row(
                ui,
                p,
                snap,
                v,
                ModelRowView {
                    hover_bg: ctx.hover_bg,
                    title: &title,
                    subtitle: sub,
                    provider_toggle: None,
                    is_child: vg.show_base,
                },
            );
            ctx.selection_dirty |= v_toggled;
            if v_remove {
                let mut next = ctx
                    .next_custom_models
                    .clone()
                    .unwrap_or_else(|| snap.custom_models.clone());
                next.retain(|id| id != &v.id);
                ctx.next_custom_models = Some(next);
            }
        }
    }

    fn render_vendor_header(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        hover_bg: cpui::Color,
        section: &VendorSection,
        expanded: bool,
        interactive: bool,
    ) {
        let (_, resp) = ui
            .row()
            .w_fill()
            .min_h(44.0)
            .px(16.0)
            .py(10.0)
            .when(interactive, |r| r.hover(|h| h.bg(hover_bg)))
            .items_center()
            .justify_between()
            .gap(12.0)
            .show_with_response(|ui| {
                ui.row().min_w(0.0).items_center().gap(8.0).show(|ui| {
                    if interactive {
                        ui.icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(14.0)
                        .text_color(c(p.text_secondary));
                    }
                    label(ui, type_scale::BODY, p.text_primary, &section.label)
                        .font_weight(weight(600))
                        .truncate();
                    if !self.only_enabled {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!("{} 个模型", section.model_count),
                        );
                    }
                });
                if section.enabled_count > 0 {
                    info_pill(ui, p, format!("{} 已启用", section.enabled_count));
                }
            });
        if interactive {
            pointer_on_hover(ui, &resp);
            if resp.clicked() && !self.expanded_vendors.remove(&section.key) {
                self.expanded_vendors.insert(section.key.clone());
            }
        }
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
        let mut list_ctx = RenderListCtx::new(hover_bg, self.show_all_models);

        let groups = build_variant_groups(&snap.models);
        let q = self.search_query.trim().to_ascii_lowercase();
        let filtering =
            !q.is_empty() || self.cap_filter != ModelCapabilityFilter::All || self.only_enabled;
        let sections = self.build_visible_sections(&groups, &snap.active_provider_id, &q);
        let use_vendor_sections = sections.len() >= 2
            && (groups.len() > VENDOR_GROUP_MIN_GROUPS
                || snap.models.len() > VENDOR_GROUP_MIN_MODELS);
        let all_vendors_expanded = use_vendor_sections
            && sections
                .iter()
                .all(|s| self.expanded_vendors.contains(&s.key));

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
                            if filter_chip(ui, p, cap.label(), active).clicked() {
                                self.cap_filter = cap;
                            }
                        }
                    });

                    ui.row().items_center().gap(6.0).show(|ui| {
                        if use_vendor_sections && !filtering {
                            let toggle_label = if all_vendors_expanded {
                                "收起全部"
                            } else {
                                "展开全部"
                            };
                            if ui.button(toggle_label).ghost().clicked() {
                                if all_vendors_expanded {
                                    self.expanded_vendors.clear();
                                } else {
                                    for s in &sections {
                                        self.expanded_vendors.insert(s.key.clone());
                                    }
                                }
                            }
                        }
                        let batch_targets = self.filter_indices(&snap.models, false);
                        let batch_total = batch_targets.len();
                        let batch_enabled = batch_targets
                            .iter()
                            .filter(|&&i| snap.models.get(i).is_some_and(|m| self.enabled_set.contains(&m.id)))
                            .count();
                        let tip = if batch_total < total {
                            "对当前筛选结果执行批量启用或停用"
                        } else {
                            "批量启用或停用当前供应商模型"
                        };
                        let batch_trigger = ui
                            .button("批量操作 ▾")
                            .outline()
                            .disabled(batch_total == 0)
                            .tooltip(tip)
                            .response();
                        if batch_total > 0 {
                            ui.dropdown_menu(&batch_trigger).align(Align::End).children(|ui| {
                                if ui.menu_item("全部启用").disabled(batch_enabled >= batch_total).clicked() {
                                    list_ctx.selection_dirty |= self.apply_batch_enabled(&snap.models, true);
                                }
                                if ui.menu_item("全部停用").disabled(batch_enabled == 0).clicked() {
                                    list_ctx.selection_dirty |= self.apply_batch_enabled(&snap.models, false);
                                }
                            });
                        }
                    });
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
                                list_ctx.next_custom_models = Some(next);
                            }
                            self.custom_model_input.clear();
                        }
                    });
                }
            });

            hairline_h(ui, p);

            scroll_column(ui).px(24.0).py(14.0).gap(10.0).show(|ui| {
                if snap.refreshing && snap.models.is_empty() {
                    tonal_section(ui, p).p(20.0).show(|ui| {
                        mount_gated_shimmer(ui, p, "正在获取模型列表…", true, true);
                    });
                } else if snap.models.is_empty() {
                    let is_unconfigured = snap.fetch_status == Some(ProviderModelFetchStatus::Unconfigured);
                    let msg = match snap.fetch_status {
                        Some(ProviderModelFetchStatus::Unconfigured) => format!(
                            "请先在「密钥与接入」中为 {} 添加 API 密钥或完成账号登录，之后自动同步模型列表。",
                            snap.active_provider_name
                        ),
                        Some(ProviderModelFetchStatus::Unsupported) => {
                            "该供应商未提供在线模型列表，可在「路由与转发」中直接填写模型名称创建路线。".into()
                        }
                        _ => "暂无模型列表数据，可点击右上角「刷新列表」重新获取。".into(),
                    };
                    tonal_section(ui, p).p(20.0).gap(10.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &msg);
                        if is_unconfigured && ui.button("去添加密钥").primary().clicked() {
                            action = Some(ModelsTabAction::GotoKeysTab);
                        }
                    });
                } else if sections.is_empty() {
                    let empty_msg = if self.only_enabled
                        && q.is_empty()
                        && self.cap_filter == ModelCapabilityFilter::All
                    {
                        "当前供应商暂无已启用的模型，可切换到「全部」挑选需要启用的模型。"
                    } else {
                        "没有符合当前搜索或能力筛选条件的模型。"
                    };
                    tonal_section(ui, p).p(20.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, empty_msg);
                    });
                } else if use_vendor_sections {
                    let total_vendors = sections.len();
                    for section in &sections {
                        if list_ctx.truncated {
                            break;
                        }
                        let expanded = filtering || self.expanded_vendors.contains(&section.key);
                        ui.key(&section.key, |ui| {
                            tonal_section(ui, p).clip_rounded_fit().show(|ui| {
                                self.render_vendor_header(
                                    ui,
                                    p,
                                    hover_bg,
                                    section,
                                    expanded,
                                    !filtering,
                                );
                                if expanded {
                                    list_ctx.first_row = false;
                                    for vg in &section.groups {
                                        if list_ctx.truncated {
                                            break;
                                        }
                                        let Some(group) = groups.get(vg.group_idx) else {
                                            continue;
                                        };
                                        self.render_group_rows(
                                            ui,
                                            p,
                                            snap,
                                            group,
                                            vg,
                                            &mut list_ctx,
                                        );
                                    }
                                }
                            });
                        });
                    }
                    if list_ctx.truncated
                        || (self.show_all_models && list_ctx.rendered_rows > MAX_VISIBLE_MODEL_ROWS)
                    {
                        tonal_section(ui, p).clip_rounded_fit().show(|ui| {
                            ui.row()
                                .w_fill()
                                .px(16.0)
                                .py(10.0)
                                .items_center()
                                .justify_center()
                                .gap(10.0)
                                .show(|ui| {
                                    if list_ctx.truncated {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            format!(
                                                "已显示前 {} 行（共 {} 个厂商）",
                                                list_ctx.rendered_rows, total_vendors
                                            ),
                                        );
                                        if ui.button("显示全部").ghost().clicked() {
                                            self.show_all_models = true;
                                        }
                                    } else if ui.button("收起超出部分").ghost().clicked() {
                                        self.show_all_models = false;
                                    }
                                });
                        });
                    }
                } else {
                    let total_groups: usize = sections.iter().map(|s| s.groups.len()).sum();
                    tonal_section(ui, p).clip_rounded_fit().show(|ui| {
                        for section in &sections {
                            for vg in &section.groups {
                                if list_ctx.truncated {
                                    break;
                                }
                                let Some(group) = groups.get(vg.group_idx) else {
                                    continue;
                                };
                                self.render_group_rows(
                                    ui,
                                    p,
                                    snap,
                                    group,
                                    vg,
                                    &mut list_ctx,
                                );
                            }
                        }
                        if list_ctx.truncated
                            || (self.show_all_models
                                && list_ctx.rendered_rows > MAX_VISIBLE_MODEL_ROWS)
                        {
                            hairline_h(ui, p);
                            ui.row()
                                .w_fill()
                                .px(16.0)
                                .py(10.0)
                                .items_center()
                                .justify_center()
                                .gap(10.0)
                                .show(|ui| {
                                    if list_ctx.truncated {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            format!(
                                                "已显示前 {} 行（共 {} 组）",
                                                list_ctx.rendered_rows, total_groups
                                            ),
                                        );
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

        if let Some(models) = list_ctx.next_custom_models {
            let _ = tx.send(Command::UpdateProviderCustomModels(
                UpdateProviderCustomModelsRequest {
                    plugin_id: snap.plugin_id.clone(),
                    provider_id: snap.active_provider_id.clone(),
                    models,
                },
            ));
        }
        if list_ctx.selection_dirty {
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
