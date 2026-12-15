//! Right workspace Tab 2 (`可用模型 (enabled/total)`) on `模型供应商`:
//! - Full-height inline model list with search, capability chips
//!   (`全部 | 深度思考 | 视觉理解 | 图像生成 | 视频生成 | 联网搜索`),
//!   context/modality tags, and 1-click switches.

use std::collections::BTreeSet;

use cpui::{Align, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem};

use super::capabilities::{
    ModelCapabilityFilter, model_has_image_gen, model_has_reasoning, model_has_video_gen,
    model_has_vision, model_has_web_search,
};
use super::catalog::ProviderBrandGroup;
use super::routing::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::pages::Status;
use crate::plugins::PluginHost;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, info_pill, label, mono_text, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{
    compute_model_selection_request, format_context_tokens, format_protocol_name, sheet_error_box,
};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::state::LiveMatrix;

#[derive(Clone, PartialEq)]
pub(super) struct ModelsTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) active_provider_name: String,
    pub(super) provider_protocols: BTreeSet<String>,
    pub(super) models: Vec<ProviderModelItem>,
    pub(super) selection_mode: String,
    pub(super) fetch_status: Option<ProviderModelFetchStatus>,
    pub(super) fetch_error: Option<String>,
    pub(super) refreshing: bool,
    pub(super) router_availability: RouterEngineAvailability,
}

pub(super) enum ModelsTabAction {
    GotoKeysTab,
    OpenRouterMarketplace,
    EnableRouterPlugin { id: String, host: PluginHost },
    OpenCorePlugins,
}

/// Persistent immediate-mode state for Tab 2 (`可用模型`).
#[derive(Debug, Default)]
pub(super) struct ProviderModelsTabState {
    last_group_key: String,
    last_provider_id: String,
    last_models: Vec<ProviderModelItem>,
    last_selection_mode: String,
    initialized: bool,
    enabled_set: BTreeSet<String>,
    prefer_allowlist: bool,
    only_enabled: bool,
    cap_filter: ModelCapabilityFilter,
    search_query: String,
}

impl ProviderModelsTabState {
    fn sync_snapshot(&mut self, snap: &ModelsTabSnapshot) {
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
            }
            self.last_group_key = snap.group_key.clone();
            self.last_provider_id = snap.active_provider_id.clone();
            self.last_models = snap.models.clone();
            self.last_selection_mode = snap.selection_mode.clone();
            self.initialized = true;
        }
    }

    fn persist_selection(&self, tx: &UnboundedSender<Command>, snap: &ModelsTabSnapshot) {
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
    }

    /// Model indices matching the active search query and capability filter
    /// (independent of the `已启用` visibility toggle so `全部启用` still enables
    /// disabled models while `全部停用` matches the visible enabled set).
    fn batch_target_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| self.matches_scope_filter(m, &q))
            .map(|(idx, _)| idx)
            .collect()
    }

    fn apply_batch_enabled(&mut self, models: &[ProviderModelItem], enable: bool) -> bool {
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

    fn filtered_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                (!self.only_enabled || self.enabled_set.contains(&m.id))
                    && self.matches_scope_filter(m, &q)
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    pub(super) fn render(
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
        let router_locked = snap.router_availability.is_blocked();

        let mut action: Option<ModelsTabAction> = None;
        let mut selection_dirty = false;

        ui.column().fill().children(|ui| {
            // Fixed top controls bar
            ui.column()
                .w_fill()
                .px(24.0)
                .pt(14.0)
                .pb(10.0)
                .gap(10.0)
                .children(|ui| {
                    if router_locked {
                        let (pill, title, detail, primary_lbl, primary_act, secondary) =
                            match &snap.router_availability {
                                RouterEngineAvailability::Disabled {
                                    id,
                                    host,
                                    needs_confirm,
                                } => (
                                    if *needs_confirm { "待确认权限" } else { "已停用" },
                                    format!("路由核心组件（{id}）当前未启用，已锁定模型配置"),
                                    "未启用核心路由组件时无法启用或切换模型，请先启用智能路由后再配置可用模型。",
                                    if *needs_confirm {
                                        "前往插件管理"
                                    } else {
                                        "立即启用"
                                    },
                                    if *needs_confirm {
                                        ModelsTabAction::OpenCorePlugins
                                    } else {
                                        ModelsTabAction::EnableRouterPlugin {
                                            id: id.clone(),
                                            host: *host,
                                        }
                                    },
                                    (!*needs_confirm)
                                        .then_some(("插件管理", ModelsTabAction::OpenCorePlugins)),
                                ),
                                _ => (
                                    "未安装",
                                    "未安装智能路由组件，已锁定模型配置"
                                        .to_string(),
                                    "请先在「插件管理 · 插件市场」安装并启用智能路由组件，之后即可配置可用模型并同步至 AI 工具。",
                                    "前往插件市场安装",
                                    ModelsTabAction::OpenRouterMarketplace,
                                    None,
                                ),
                            };
                        tonal_section(ui, p)
                            .p(12.0)
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.column().w_fill().gap(3.0).children(|ui| {
                                    ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                                        dot(ui, p, Status::Warn);
                                        label(ui, type_scale::BODY, p.text_primary, &title)
                                            .font_weight(weight(600));
                                        status_pill(ui, p, Status::Warn, pill);
                                    });
                                    label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
                                });
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    if let Some((sec_lbl, sec_act)) = secondary
                                        && ui.button(sec_lbl).outline().clicked()
                                    {
                                        action = Some(sec_act);
                                    }
                                    if ui.button(primary_lbl).primary().clicked() {
                                        action = Some(primary_act);
                                    }
                                });
                            });
                    }
                    // Row 1: Search + count + All/Enabled toggle + Refresh icon
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row().w_fill().max_w(340.0).children(|ui| {
                                ui.text_input(&mut self.search_query)
                                    .placeholder("搜索模型名称或 ID…")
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

                    // Row 2: Capability filter chips (left) + batch actions dropdown (right)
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
                            let batch_disabled = router_locked || batch_total == 0;
                            let can_enable_all = !batch_disabled && batch_enabled < batch_total;
                            let can_disable_all = !batch_disabled && batch_enabled > 0;
                            let is_filtered_scope = batch_total < total;

                            let batch_trigger = ui
                                .button("批量操作 ▾")
                                .outline()
                                .disabled(batch_disabled)
                                .tooltip(if router_locked {
                                    "请先安装并启用智能路由组件"
                                } else if is_filtered_scope {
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

            let filtered = self.filtered_indices(&snap.models);

            // Scrollable full-height inline model list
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
                } else if filtered.is_empty() {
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
                        for (pos, idx) in filtered.into_iter().enumerate() {
                            let Some(m) = snap.models.get(idx) else {
                                continue;
                            };
                            if pos > 0 {
                                hairline_h(ui, p);
                            }
                            let mut is_on = self.enabled_set.contains(&m.id);
                            let primary_title = crate::model_names::item_title(m);
                            let ctx_tag = m
                                .limit
                                .as_ref()
                                .and_then(|l| l.context)
                                .map(format_context_tokens);
                            let has_think = model_has_reasoning(m);
                            let has_vis = model_has_vision(m);
                            let has_img_gen = model_has_image_gen(m);
                            let has_vid_gen = model_has_video_gen(m);
                            let has_web = model_has_web_search(m);
                            // Only display protocol badge when model uses a specialized protocol
                            // not already listed in the provider's header summary.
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
                                        // Left: clean title + monospace ID
                                        ui.column().w_fill().min_w(140.0).gap(2.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                if is_on {
                                                    p.text_primary
                                                } else {
                                                    p.text_secondary
                                                },
                                                &primary_title,
                                            )
                                            .font_weight(weight(if is_on { 600 } else { 500 }))
                                            .truncate();
                                            if primary_title != m.id {
                                                mono_text(ui, p.text_tertiary, &m.id).truncate();
                                            }
                                        });

                                        // Middle: aligned context window + scannable capability tags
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
                                                    if has_img_gen {
                                                        info_pill(ui, p, "图像生成");
                                                    }
                                                    if has_vid_gen {
                                                        info_pill(ui, p, "视频生成");
                                                    }
                                                    if has_think {
                                                        subtle_pill(ui, p, "深度思考");
                                                    }
                                                    if has_vis {
                                                        subtle_pill(ui, p, "视觉理解");
                                                    }
                                                    if has_web {
                                                        subtle_pill(ui, p, "联网搜索");
                                                    }
                                                    for proto_lbl in &distinct_protos {
                                                        subtle_pill(ui, p, *proto_lbl);
                                                    }
                                                });
                                        });

                                        // Right: switch or lock badge
                                        if router_locked {
                                            subtle_pill(
                                                ui,
                                                p,
                                                if is_on { "已启用 · 锁定" } else { "已锁定" },
                                            );
                                        } else if ui.switch(&mut is_on, "").changed() {
                                            if is_on {
                                                self.enabled_set.insert(m.id.clone());
                                            } else {
                                                self.enabled_set.remove(&m.id);
                                            }
                                            selection_dirty = true;
                                        }
                                    });
                            });
                        }
                    });
                }
            });
        });

        if selection_dirty && !router_locked {
            self.persist_selection(tx, snap);
        }
        action
    }
}

pub(super) fn build_models_tab_snapshot(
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
        router_availability: resolve_router_engine_availability(
            live.router_status.as_ref(),
            live.local_plugins.as_ref(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use serde_json::json;
    use zenpie_api::{
        ProviderCapabilityInfo, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
        ProviderModelsResponse, RouterStatus,
    };

    use super::{ModelCapabilityFilter, ProviderModelsTabState};
    use crate::session::Command;
    use crate::shell::PageId;
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::models::ProviderDetailTab;
    use crate::ui::state::LiveMatrix;

    fn sample_models() -> Vec<ProviderModelItem> {
        vec![
            ProviderModelItem {
                id: "o3-reasoner".into(),
                name: "o3 Reasoner".into(),
                reasoning_efforts: vec!["high".into()],
                capabilities: Some(json!({ "reasoning": true })),
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "o4-mini".into(),
                name: "o4 Mini".into(),
                reasoning_efforts: vec!["medium".into()],
                capabilities: Some(json!({ "reasoning": true })),
                enabled: false,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-4.1".into(),
                name: "GPT-4.1".into(),
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "gpt-4o-mini".into(),
                name: "GPT-4o Mini".into(),
                enabled: false,
                ..ProviderModelItem::default()
            },
        ]
    }

    fn click_label(ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, label: &str) {
        let bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .and_then(|(_, n)| n.bounds())
            .unwrap_or_else(|| panic!("expected accessibility node with label {label:?}"));
        let cx = ((bounds.x0 + bounds.x1) * 0.5) as f32;
        let cy = ((bounds.y0 + bounds.y1) * 0.5) as f32;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, shell);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(off, shell);
        ctx.input.released = false;
        ctx.frame(off, shell);
    }

    #[core::prelude::v1::test]
    fn batch_toggle_handles_all_filtered_and_only_enabled_views() {
        let models = sample_models();
        let mut st = ProviderModelsTabState {
            enabled_set: ["o3-reasoner".into(), "gpt-4.1".into()].into(),
            cap_filter: ModelCapabilityFilter::Reasoning,
            ..ProviderModelsTabState::default()
        };

        // Capability filter (`深度思考`) only affects reasoning models.
        assert!(st.apply_batch_enabled(&models, true));
        assert!(st.enabled_set.contains("o3-reasoner"));
        assert!(st.enabled_set.contains("o4-mini"));
        assert!(!st.enabled_set.contains("gpt-4o-mini"));
        assert!(!st.apply_batch_enabled(&models, true));

        // Disabling filtered reasoning models leaves non-reasoning enabled models intact.
        assert!(st.apply_batch_enabled(&models, false));
        assert!(!st.enabled_set.contains("o3-reasoner"));
        assert!(!st.enabled_set.contains("o4-mini"));
        assert!(st.enabled_set.contains("gpt-4.1"));

        // With `only_enabled = true`, `全部启用` still enables matching disabled models.
        st.cap_filter = ModelCapabilityFilter::All;
        st.only_enabled = true;
        assert!(st.apply_batch_enabled(&models, true));
        assert_eq!(st.enabled_set.len(), models.len());
        assert!(st.apply_batch_enabled(&models, false));
        assert!(st.enabled_set.is_empty());
    }

    #[core::prelude::v1::test]
    fn batch_actions_dropdown_renders_on_filter_row_right_and_dispatches_updates() {
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.router_status = Some(RouterStatus {
            plugin_id: Some("router-core".into()),
            ..RouterStatus::default()
        });
        live.provider_capabilities = vec![ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        }];
        live.provider_models = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-openai".into(),
                provider_id: "openai-main".into(),
                label: "OpenAI".into(),
                pool: "openai-main".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                models: sample_models(),
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };

        let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
        shell.live = Some(live);
        shell.models_ui.selected_group = Some("provider-openai".into());
        shell.models_ui.provider_tab = ProviderDetailTab::Models;

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        // Verify `批量操作 ▾` sits to the right of the last filter chip (`联网搜索`) on the same row.
        let chip_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("联网搜索") || n.value() == Some("联网搜索"))
            .and_then(|(_, n)| n.bounds())
            .expect("联网搜索 chip bounds");
        let batch_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("批量操作 ▾"))
            .and_then(|(_, n)| n.bounds())
            .expect("批量操作 ▾ button bounds");
        assert!(
            batch_bounds.x0 > chip_bounds.x1,
            "batch dropdown must be to the right of filter chips: {batch_bounds:?} vs {chip_bounds:?}"
        );
        assert!(
            ((batch_bounds.y0 + batch_bounds.y1) * 0.5 - (chip_bounds.y0 + chip_bounds.y1) * 0.5)
                .abs()
                <= 6.0,
            "batch dropdown must align on the filter chip row: {batch_bounds:?} vs {chip_bounds:?}"
        );

        // Open dropdown and click `全部启用`.
        click_label(&mut ctx, &mut off, &mut shell, "批量操作 ▾");
        click_label(&mut ctx, &mut off, &mut shell, "全部启用");
        let enable_req = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::UpdateProviderModelsSelection(req) => Some(req),
                _ => None,
            })
            .last()
            .expect("clicking 全部启用 must dispatch UpdateProviderModelsSelection");
        assert_eq!(enable_req.enabled.len(), 4);

        // Open dropdown again and click `全部停用`.
        click_label(&mut ctx, &mut off, &mut shell, "批量操作 ▾");
        click_label(&mut ctx, &mut off, &mut shell, "全部停用");
        let disable_req = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|cmd| match cmd {
                Command::UpdateProviderModelsSelection(req) => Some(req),
                _ => None,
            })
            .last()
            .expect("clicking 全部停用 must dispatch UpdateProviderModelsSelection");
        assert!(
            disable_req.enabled.is_empty(),
            "clicking 全部停用 must disable all models: {disable_req:?}"
        );
    }
}
