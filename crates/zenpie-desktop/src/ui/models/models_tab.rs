//! Right workspace Tab 2 (`可用模型 (enabled/total)`) on `模型供应商`:
//! - Full-height inline model list with search, capability chips
//!   (`全部 | 已启用 | 深度思考 | 视觉理解 | 图像生成 | 视频生成 | 联网搜索`),
//!   `全选 / 仅推荐 / 清空` batch buttons, context/modality/format tags, and 1-click switches.

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem};

use super::capabilities::{
    ModelCapabilityFilter, model_has_image_gen, model_has_reasoning, model_has_video_gen,
    model_has_vision, model_has_web_search, recommended_model_ids,
};
use super::catalog::ProviderBrandGroup;
use super::routing::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::pages::Status;
use crate::plugins::PluginHost;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, hairline_h, info_pill, label, mono_text, pointer_on_hover, scroll_column,
    state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{
    compute_model_selection_request, format_context_tokens, format_protocol_name,
    format_reasoning_summary, sheet_error_box,
};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::state::LiveMatrix;

#[derive(Clone, PartialEq)]
pub(super) struct ModelsTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) active_provider_name: String,
    pub(super) variants: Vec<(String, String, Option<String>, usize, usize)>,
    pub(super) models: Vec<ProviderModelItem>,
    pub(super) selection_mode: String,
    pub(super) fetch_status: Option<ProviderModelFetchStatus>,
    pub(super) fetch_error: Option<String>,
    pub(super) refreshing: bool,
    pub(super) router_availability: RouterEngineAvailability,
}

pub(super) enum ModelsTabAction {
    SelectPlan {
        group_key: String,
        provider_id: String,
    },
    GotoKeysTab,
    OpenRouterMarketplace,
    EnableRouterPlugin {
        id: String,
        host: PluginHost,
    },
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

    fn filtered_indices(&self, models: &[ProviderModelItem]) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                let is_on = self.enabled_set.contains(&m.id);
                let cap_ok = match self.cap_filter {
                    ModelCapabilityFilter::All => true,
                    ModelCapabilityFilter::Enabled => is_on,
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
                m.id.to_ascii_lowercase().contains(&q)
                    || m.name.to_ascii_lowercase().contains(&q)
                    || m.owned_by
                        .as_deref()
                        .is_some_and(|o| o.to_ascii_lowercase().contains(&q))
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
        let filtered = self.filtered_indices(&snap.models);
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
                                    "未安装智能路由核心组件（router-core），已锁定模型配置"
                                        .to_string(),
                                    "请先在「插件管理 · 插件市场」安装并启用官方智能路由核心组件，之后即可配置可用模型并同步至 AI 工具。",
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
                                        && ui.button(sec_lbl).outline().small().clicked()
                                    {
                                        action = Some(sec_act);
                                    }
                                    if ui.button(primary_lbl).primary().small().clicked() {
                                        action = Some(primary_act);
                                    }
                                });
                            });
                    }
                    // Optional multi-plan selector strip
                    if snap.variants.len() > 1 {
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            for (prov_id, title, reg, en_cnt, tot_cnt) in &snap.variants {
                                let active = prov_id == &snap.active_provider_id;
                                let lbl = match reg {
                                    Some(r) => format!("{title} · {r}"),
                                    None => title.clone(),
                                };
                                ui.key(prov_id, |ui| {
                                    let (_, resp) = ui
                                        .row()
                                        .px(10.0)
                                        .py(5.0)
                                        .gap(6.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container
                                        }))
                                        .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                        .items_center()
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if active {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_primary
                                                },
                                                &lbl,
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                            subtle_pill(ui, p, format!("{en_cnt}/{tot_cnt}"));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        action = Some(ModelsTabAction::SelectPlan {
                                            group_key: snap.group_key.clone(),
                                            provider_id: prov_id.clone(),
                                        });
                                    }
                                });
                            }
                        });
                    }

                    // Search + count + refresh row
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row().w_fill().max_w(360.0).children(|ui| {
                                ui.text_input(&mut self.search_query)
                                    .placeholder("搜索模型 ID 或名称…")
                                    .icon(IconName::Search)
                                    .clearable()
                                    .small()
                                    .w_fill();
                            });

                            ui.row().items_center().gap(8.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("已启用 {enabled_count} / 共 {total} 个模型"),
                                );
                                if ui
                                    .button(if snap.refreshing { "刷新中…" } else { "刷新列表" })
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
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

                    // Capability chips + batch buttons
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().items_center().flex_wrap().gap(5.0).children(|ui| {
                                for cap in ModelCapabilityFilter::ALL {
                                    let active = self.cap_filter == cap;
                                    let (_, resp) = ui
                                        .row()
                                        .h(26.0)
                                        .px(10.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .items_center()
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container_high
                                        }))
                                        .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if active {
                                                    p.on_primary_container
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

                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui
                                    .button("全选")
                                    .outline()
                                    .small()
                                    .disabled(total == 0 || router_locked)
                                    .clicked()
                                {
                                    self.prefer_allowlist = false;
                                    self.enabled_set =
                                        snap.models.iter().map(|m| m.id.clone()).collect();
                                    selection_dirty = true;
                                }
                                if ui
                                    .button("仅推荐")
                                    .outline()
                                    .small()
                                    .disabled(total == 0 || router_locked)
                                    .clicked()
                                {
                                    self.prefer_allowlist = true;
                                    self.enabled_set = recommended_model_ids(&snap.models);
                                    selection_dirty = true;
                                }
                                if ui
                                    .button("清空")
                                    .ghost()
                                    .small()
                                    .disabled(total == 0 || router_locked)
                                    .clicked()
                                {
                                    self.prefer_allowlist = true;
                                    self.enabled_set.clear();
                                    selection_dirty = true;
                                }
                            });
                        });

                    if let Some(err) = &snap.fetch_error {
                        sheet_error_box(ui, p, err);
                    }
                });

            hairline_h(ui, p);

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
                        if is_unconfigured && ui.button("去添加密钥").primary().small().clicked() {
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
                            let display_name = (!m.name.trim().is_empty()
                                && !m.name.eq_ignore_ascii_case(&m.id))
                            .then_some(m.name.as_str());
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
                            let reasoning_note = format_reasoning_summary(&m.reasoning_efforts);

                            ui.key(&m.id, |ui| {
                                ui.row()
                                    .w_fill()
                                    .min_h(50.0)
                                    .px(14.0)
                                    .py(9.0)
                                    .hover(|h| h.bg(hover_bg))
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(3.0).children(|ui| {
                                            ui.row()
                                                .items_center()
                                                .flex_wrap()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    dot(
                                                        ui,
                                                        p,
                                                        if is_on {
                                                            Status::Ok
                                                        } else {
                                                            Status::Idle
                                                        },
                                                    );
                                                    mono_text(
                                                        ui,
                                                        if is_on {
                                                            p.text_primary
                                                        } else {
                                                            p.text_secondary
                                                        },
                                                        &m.id,
                                                    )
                                                    .font_weight(weight(if is_on {
                                                        600
                                                    } else {
                                                        400
                                                    }));
                                                    if let Some(name) = display_name {
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_secondary,
                                                            name,
                                                        );
                                                    }
                                                });

                                            ui.row()
                                                .pl(15.0)
                                                .items_center()
                                                .flex_wrap()
                                                .gap(5.0)
                                                .children(|ui| {
                                                    if let Some(ctx_str) = &ctx_tag {
                                                        info_pill(ui, p, ctx_str);
                                                    }
                                                    for proto in m.protocols.iter().take(3) {
                                                        subtle_pill(
                                                            ui,
                                                            p,
                                                            format_protocol_name(proto),
                                                        );
                                                    }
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
                                                    if let Some(note) = &reasoning_note {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            note,
                                                        );
                                                    }
                                                });
                                        });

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

    let variants = group
        .variants
        .iter()
        .map(|v| {
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                v.enabled_models,
                v.total_models,
            )
        })
        .collect();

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
        variants,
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
