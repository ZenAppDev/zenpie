//! Tab 2「快速接入代码（curl / SDK）」整合工作区：
//! 将原「路由与转发 → 协议兼容」与「服务与密钥 → 快速接入代码」合二为一，消除协议端点、
//! 调用示例与 4×4 兼容矩阵的重复展示：
//! - Zone 1：顶部协议转换引擎状态条（运行态摘要 + AI 工具同步 + 引擎与遥测抽屉入口）；
//! - Zone 2：统一主从卡片（左栏对话协议端点 + 非对话直转接口 + 根地址复制；右栏完整接口地址、
//!   示例模型代入、curl/Python 带行号代码块与 1×N 目标供应商映射芯片）；
//! - Zone 3：底部双栏（左 4×4 对话协议兼容矩阵 + 右 协议兼容策略配置）。

use cpui::{Align, Side, Ui};
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig};

use super::keys_zones::outlined_card;
use crate::pages::Status;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, dot, empty_state_card, hairline_h, hairline_v, label,
    mono_text, pointer_on_hover, segmented_control, state_layer_hover, status_pill, subtle_pill,
    weight,
};
use crate::ui::protocol::{
    MatrixCell, ProtocolAction, ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel,
    ProtocolSnippetsMeta, build_gateway_endpoint_url, endpoint_list_protocols,
    expand_snippet_base_url, format_capability_summary, format_protocol_row_badge,
    format_runtime_stats, normalize_gateway_base_url, normalize_protocol_id,
    passthrough_list_protocols, protocol_spec, render_compat_policy_controls,
    render_target_mapping_chip, resolve_engine_state, summarize_configured_provider_protocols,
};

const QUICKSTART_RAIL_W: f32 = 244.0;

/// Tab 2 本地交互状态（存储于 `GatewayPageState`）。
#[derive(Debug, Clone, Default)]
pub(super) struct GatewayQuickStartState {
    pub(super) sdk_mode: usize,
    pub(super) selected_model_id: Option<String>,
    pub(super) copied_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedEndpointKind {
    Chat(String),
    Passthrough(String),
    Empty,
}

fn resolve_selected_endpoint(
    saved: Option<&str>,
    chat_protos: &[String],
    passthrough_protos: &[String],
) -> SelectedEndpointKind {
    if let Some(want) = saved {
        if let Some(p) = chat_protos.iter().find(|id| id.as_str() == want) {
            return SelectedEndpointKind::Chat(p.clone());
        }
        if let Some(p) = passthrough_protos.iter().find(|id| id.as_str() == want) {
            return SelectedEndpointKind::Passthrough(p.clone());
        }
    }
    if let Some(first) = chat_protos.first() {
        return SelectedEndpointKind::Chat(first.clone());
    }
    if let Some(first) = passthrough_protos.first() {
        return SelectedEndpointKind::Passthrough(first.clone());
    }
    SelectedEndpointKind::Empty
}

/// 将代码片段中的示例模型替换为当前所选模型（纯函数，便于测试）。
pub(super) fn customize_protocol_snippet(raw: &str, selected_model: Option<&str>) -> String {
    let mut out = raw.to_string();

    if let Some(model) = selected_model.map(str::trim).filter(|s| !s.is_empty()) {
        out = replace_json_field_value(&out, "\"model\":", model);
        out = replace_python_kwarg_value(&out, "model=", model);
    }

    out
}

fn replace_json_field_value(src: &str, field_prefix: &str, replacement: &str) -> String {
    let Some(pos) = src.find(field_prefix) else {
        return src.to_string();
    };
    let after_key = pos + field_prefix.len();
    let rest = &src[after_key..];
    let Some(open_q) = rest.find('"') else {
        return src.to_string();
    };
    let val_start = after_key + open_q + 1;
    let Some(close_q) = src[val_start..].find('"') else {
        return src.to_string();
    };
    let val_end = val_start + close_q;
    let mut out = String::with_capacity(src.len() + replacement.len());
    out.push_str(&src[..val_start]);
    out.push_str(replacement);
    out.push_str(&src[val_end..]);
    out
}

fn replace_python_kwarg_value(src: &str, kwarg_prefix: &str, replacement: &str) -> String {
    let Some(pos) = src.find(kwarg_prefix) else {
        return src.to_string();
    };
    let after = pos + kwarg_prefix.len();
    let rest = &src[after..];
    let Some(quote) = rest.chars().next().filter(|&ch| ch == '"' || ch == '\'') else {
        return src.to_string();
    };
    let val_start = after + quote.len_utf8();
    let Some(close_q) = src[val_start..].find(quote) else {
        return src.to_string();
    };
    let val_end = val_start + close_q;
    let mut out = String::with_capacity(src.len() + replacement.len());
    out.push_str(&src[..val_start]);
    out.push_str(replacement);
    out.push_str(&src[val_end..]);
    out
}

fn collect_selectable_models(live: &crate::ui::state::LiveMatrix) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    let mut push_unique = |id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty() && !models.iter().any(|existing| existing == trimmed) {
            models.push(trimmed.to_string());
        }
    };
    if let Some(def) = live.router_config.default_route.as_deref() {
        push_unique(def);
    }
    for m in &live.detailed_models {
        push_unique(&m.id);
    }
    for entry in &live.provider_models.providers {
        for m in &entry.models {
            if m.enabled {
                push_unique(&m.id);
            }
        }
    }
    models
}

impl ShellView {
    /// 渲染整合后的 Tab 2「快速接入代码（curl / SDK）」完整工作区。
    pub(super) fn gateway_quickstart_tab(
        &mut self,
        ui: &mut Ui<'_>,
        base_url: &str,
        qs: &mut GatewayQuickStartState,
        actions: &mut Vec<ProtocolAction>,
    ) {
        let p = self.palette;
        let (content_w, scale) = self.gateway_content_metrics(ui);
        let wide_master_detail = content_w >= 860.0 * scale;
        let two_col_bottom = content_w >= 880.0 * scale;

        let Some(live) = self.live.as_ref() else {
            return;
        };

        let cfg = live.protocol.config.clone();
        let snippets_meta = live.protocol_snippets.clone();
        let catalog = live.protocol_catalog.clone();
        let caps = live.protocol.capabilities.clone();
        let installed = live
            .local_plugins
            .as_ref()
            .map(|lp| lp.installed.as_slice())
            .unwrap_or(&[]);
        let connected = live.overview.is_some() || live.snapshot_loaded;
        let engine_state = resolve_engine_state(&live.protocol, installed, connected);
        let matrix = ProtocolMatrixModel::from_capabilities(caps.as_ref(), catalog.as_ref());
        let cap_summary = format_capability_summary(&engine_state, &matrix);
        let runtime_stats = (live.protocol.translations_ok > 0 || live.protocol.active_streams > 0)
            .then(|| format_runtime_stats(&live.protocol, engine_state.is_active()));
        let provider_context = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &matrix.protocols,
            catalog.as_ref(),
            caps.as_ref(),
        );
        let chat_protos = endpoint_list_protocols(&matrix, catalog.as_ref());
        let passthrough_protos = passthrough_list_protocols(catalog.as_ref(), caps.as_ref());
        let selected = resolve_selected_endpoint(
            self.models_ui.protocol_ui.selected_protocol.as_deref(),
            &chat_protos,
            &passthrough_protos,
        );
        let models = collect_selectable_models(live);
        let normalized_base = normalize_gateway_base_url(base_url);

        // 自动校正已失效的选中模型
        if let Some(sel_m) = &qs.selected_model_id
            && !models.iter().any(|m| m == sel_m)
        {
            qs.selected_model_id = None;
        }
        if qs.selected_model_id.is_none()
            && let Some(first) = models.first()
        {
            qs.selected_model_id = Some(first.clone());
        }

        // Zone 1: 顶部协议转换引擎状态条
        render_protocol_engine_strip(
            ui,
            &p,
            &engine_state,
            &cap_summary,
            runtime_stats.as_deref(),
            actions,
        );

        // Zone 2: 统一主从接入工作区（左：对话端点 + 非对话直转；右：地址 + 模型代入代码块 + 1×N 映射）
        render_unified_quickstart_card(
            ui,
            &p,
            UnifiedQuickstartCtx {
                base_url: &normalized_base,
                wide_master_detail,
                engine_state: &engine_state,
                matrix: &matrix,
                catalog: catalog.as_ref(),
                caps: caps.as_ref(),
                snippets_meta: snippets_meta.as_ref(),
                chat_protos: &chat_protos,
                passthrough_protos: &passthrough_protos,
                selected: &selected,
                models: &models,
                provider_context: &provider_context,
            },
            qs,
            actions,
        );

        // Zone 3: 底部双栏（对话协议兼容矩阵 4×4 + 协议兼容策略）
        render_bottom_matrix_and_policy(
            ui,
            &p,
            two_col_bottom,
            &engine_state,
            &cfg,
            &matrix,
            catalog.as_ref(),
            caps.as_ref(),
            actions,
        );
    }
}

fn render_protocol_engine_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    cap_summary: &str,
    runtime_stats: Option<&str>,
    actions: &mut Vec<ProtocolAction>,
) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    let is_disabled = matches!(state, ProtocolEngineState::ExternalDisabled { .. });
    let strip_bg = if is_disabled {
        c_alpha(p.warn_soft, bg_alpha)
    } else {
        c_alpha(p.surface_container_low, bg_alpha)
    };
    let strip_border = if is_disabled {
        c_alpha(p.warn, 0.35)
    } else {
        c(p.hairline)
    };
    let subtitle = if is_disabled {
        "协议转换组件已停用，当前仅支持同协议直转；启用后可恢复全协议自动互转。".to_string()
    } else if let Some(stats) = runtime_stats {
        format!("{cap_summary} · {stats}")
    } else {
        cap_summary.to_string()
    };

    ui.row()
        .w_fill()
        .px(16.0)
        .py(12.0)
        .rounded(size::CARD_RADIUS)
        .bg(strip_bg)
        .border(1.0, strip_border)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().min_w(220.0).gap(3.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        dot(ui, p, state.status());
                        label(ui, type_scale::BODY, p.text_primary, state.engine_title())
                            .font_weight(weight(600));
                        status_pill(ui, p, state.status(), state.pill_label());
                    });
                label(ui, type_scale::CAPTION, p.text_secondary, &subtitle).w_fill();
            });

            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                if let ProtocolEngineState::ExternalDisabled { installed_ids } = state
                    && let Some(pid) = installed_ids.first()
                    && ui.button("立即启用组件").primary().clicked()
                {
                    actions.push(ProtocolAction::EnablePlugin(pid.clone()));
                }
                if ui.button("AI 工具同步").outline().clicked() {
                    actions.push(ProtocolAction::Goto(PageId::Agents));
                }
                if ui.button("引擎与遥测").outline().clicked() {
                    actions.push(ProtocolAction::OpenMatrixDrawer);
                }
            });
        });
}

struct UnifiedQuickstartCtx<'a> {
    base_url: &'a str,
    wide_master_detail: bool,
    engine_state: &'a ProtocolEngineState,
    matrix: &'a ProtocolMatrixModel,
    catalog: Option<&'a ProtocolCatalogMeta>,
    caps: Option<&'a ProtocolCapabilities>,
    snippets_meta: Option<&'a ProtocolSnippetsMeta>,
    chat_protos: &'a [String],
    passthrough_protos: &'a [String],
    selected: &'a SelectedEndpointKind,
    models: &'a [String],
    provider_context: &'a str,
}

fn render_unified_quickstart_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    let has_any_endpoints = !ctx.chat_protos.is_empty() || !ctx.passthrough_protos.is_empty();
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    let rail_bg = c_alpha(p.surface_container_low, bg_alpha);

    let (_, card_resp) = outlined_card(ui, p).p(1.0).children_with_response(|ui| {
        if !has_any_endpoints {
            ui.column().w_fill().p(18.0).gap(12.0).children(|ui| {
                render_empty_protocol_workspace(ui, p, ctx.base_url, ctx.engine_state, qs, actions);
            });
            return;
        }

        if ctx.wide_master_detail {
            ui.row().w_fill().items_stretch().children(|ui| {
                // 左侧端点导航栏（对话协议端点 + 非对话直转接口 + 根地址复制）
                ui.column()
                    .w(QUICKSTART_RAIL_W)
                    .rounded(size::CARD_RADIUS - 1.0)
                    .bg(rail_bg)
                    .p(12.0)
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        render_endpoint_rail_lists(ui, p, &ctx, qs, actions);
                        ui.column().w_fill().gap(10.0).children(|ui| {
                            hairline_h(ui, p);
                            if ui
                                .button("复制接口根地址")
                                .icon(IconName::Copy)
                                .outline()
                                .w_fill()
                                .clicked()
                            {
                                ui.copy_text(ctx.base_url);
                                qs.copied_hint = Some("已复制网关地址".into());
                                actions.push(ProtocolAction::CopyNotice(
                                    "已复制 AI 接口根地址".into(),
                                ));
                            }
                        });
                    });

                hairline_v(ui, p);

                // 右侧协议接入指南 + 实时模型代入代码区 + 1×N 目标供应商映射
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .p(20.0)
                    .gap(14.0)
                    .children(|ui| {
                        render_selected_endpoint_detail(ui, p, &ctx, qs, actions);
                    });
            });
        } else {
            // 中窄窗口：顶部端点切换条 + 下方满宽详情工作区
            ui.column()
                .w_fill()
                .bg(rail_bg)
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .children(|ui| {
                    render_compact_endpoint_picker(ui, p, &ctx, qs, actions);
                });
            hairline_h(ui, p);
            ui.column()
                .w_fill()
                .min_w(0.0)
                .p(16.0)
                .gap(14.0)
                .children(|ui| {
                    render_selected_endpoint_detail(ui, p, &ctx, qs, actions);
                });
        }
    });
    #[cfg(test)]
    super::gateway::LAST_GATEWAY_PROBE.with(|slot| {
        slot.borrow_mut().quickstart_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(test))]
    let _ = card_resp;
}

fn render_endpoint_rail_lists(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    ui.column().w_fill().gap(4.0).children(|ui| {
        if !ctx.chat_protos.is_empty() {
            ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    format!("对话协议端点（{}）", ctx.chat_protos.len()),
                )
                .font_weight(weight(600));
            });

            for proto_id in ctx.chat_protos {
                let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
                let is_sel = matches!(ctx.selected, SelectedEndpointKind::Chat(s) if s == proto_id);
                let title_fg = if is_sel {
                    p.on_primary_container
                } else {
                    p.text_primary
                };
                let sub_fg = if is_sel {
                    p.on_primary_container
                } else {
                    p.text_tertiary
                };
                ui.key(proto_id, |ui| {
                    let (_, resp) = ui
                        .column()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .gap(2.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .when(is_sel, |d| d.bg(c(p.primary_container)))
                        .when(!is_sel, |d| d.hover(|h| h.bg(hover_bg)))
                        .children_with_response(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(6.0)
                                .children(|ui| {
                                    label(ui, type_scale::SUB, title_fg, &spec.label)
                                        .font_weight(weight(if is_sel { 600 } else { 500 }))
                                        .truncate();
                                    dot(
                                        ui,
                                        p,
                                        if ctx.engine_state.is_active() {
                                            Status::Ok
                                        } else {
                                            Status::Idle
                                        },
                                    );
                                });
                            mono_text(ui, sub_fg, &spec.method_path).truncate();
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        qs.copied_hint = None;
                        actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
                    }
                });
            }
        }

        if !ctx.passthrough_protos.is_empty() {
            ui.column()
                .w_fill()
                .py(5.0)
                .children(|ui| hairline_h(ui, p));
            ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    format!("非对话直转接口（{}）", ctx.passthrough_protos.len()),
                )
                .font_weight(weight(600));
            });

            for proto_id in ctx.passthrough_protos {
                let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
                let is_sel =
                    matches!(ctx.selected, SelectedEndpointKind::Passthrough(s) if s == proto_id);
                let title_fg = if is_sel {
                    p.on_primary_container
                } else {
                    p.text_primary
                };
                let sub_fg = if is_sel {
                    p.on_primary_container
                } else {
                    p.text_tertiary
                };
                ui.key(proto_id, |ui| {
                    let (_, resp) = ui
                        .column()
                        .w_fill()
                        .px(10.0)
                        .py(7.0)
                        .gap(2.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .when(is_sel, |d| d.bg(c(p.primary_container)))
                        .when(!is_sel, |d| d.hover(|h| h.bg(hover_bg)))
                        .children_with_response(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(6.0)
                                .children(|ui| {
                                    label(ui, type_scale::SUB, title_fg, &spec.label)
                                        .font_weight(weight(if is_sel { 600 } else { 500 }))
                                        .truncate();
                                    subtle_pill(ui, p, "直转");
                                });
                            mono_text(ui, sub_fg, &spec.method_path).truncate();
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        qs.copied_hint = None;
                        actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
                    }
                });
            }
        }
    });
}

fn render_compact_endpoint_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::CAPTION, p.text_tertiary, "选择接口协议")
                .font_weight(weight(600));
            if ui
                .button("复制接口根地址")
                .icon(IconName::Copy)
                .outline()
                .clicked()
            {
                ui.copy_text(ctx.base_url);
                qs.copied_hint = Some("已复制网关地址".into());
                actions.push(ProtocolAction::CopyNotice("已复制 AI 接口根地址".into()));
            }
        });

    ui.flow().w_fill().gap(6.0).children(|ui| {
        for proto_id in ctx.chat_protos {
            let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
            let is_sel = matches!(ctx.selected, SelectedEndpointKind::Chat(s) if s == proto_id);
            let (_, resp) = ui
                .row()
                .px(10.0)
                .py(5.0)
                .gap(6.0)
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .when(is_sel, |r| r.bg(c(p.primary_container)))
                .when(!is_sel, |r| {
                    r.bg(c(p.canvas))
                        .border(1.0, c(p.hairline))
                        .hover(|h| h.bg(hover_bg))
                })
                .items_center()
                .children_with_response(|ui| {
                    dot(
                        ui,
                        p,
                        if ctx.engine_state.is_active() {
                            Status::Ok
                        } else {
                            Status::Idle
                        },
                    );
                    label(
                        ui,
                        type_scale::SUB,
                        if is_sel {
                            p.on_primary_container
                        } else {
                            p.text_primary
                        },
                        &spec.label,
                    )
                    .font_weight(weight(if is_sel { 600 } else { 500 }));
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() {
                qs.copied_hint = None;
                actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
            }
        }
        for proto_id in ctx.passthrough_protos {
            let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
            let is_sel =
                matches!(ctx.selected, SelectedEndpointKind::Passthrough(s) if s == proto_id);
            let (_, resp) = ui
                .row()
                .px(10.0)
                .py(5.0)
                .gap(6.0)
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .when(is_sel, |r| r.bg(c(p.primary_container)))
                .when(!is_sel, |r| {
                    r.bg(c(p.canvas))
                        .border(1.0, c(p.hairline))
                        .hover(|h| h.bg(hover_bg))
                })
                .items_center()
                .children_with_response(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        if is_sel {
                            p.on_primary_container
                        } else {
                            p.text_primary
                        },
                        &spec.label,
                    )
                    .font_weight(weight(if is_sel { 600 } else { 500 }));
                    subtle_pill(ui, p, "直转");
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() {
                qs.copied_hint = None;
                actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
            }
        }
    });
}

fn render_selected_endpoint_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: &UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    match ctx.selected {
        SelectedEndpointKind::Chat(proto_id) => {
            render_chat_quickstart_detail(ui, p, proto_id, ctx, qs, actions);
        }
        SelectedEndpointKind::Passthrough(proto_id) => {
            render_passthrough_quickstart_detail(ui, p, proto_id, ctx, qs, actions);
        }
        SelectedEndpointKind::Empty => {
            render_empty_protocol_workspace(ui, p, ctx.base_url, ctx.engine_state, qs, actions);
        }
    }
}

fn render_chat_quickstart_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    proto_id: &str,
    ctx: &UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
    let full_url = build_gateway_endpoint_url(ctx.base_url, proto_id, ctx.catalog, ctx.caps);
    let display_url = full_url.as_deref().unwrap_or(ctx.base_url);
    let row_badge = format_protocol_row_badge(ctx.matrix, proto_id, ctx.engine_state.is_active());

    // 1. Header: 协议名称 + 打通状态 + 适用工具说明
    ui.column().w_fill().gap(4.0).children(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{} 接入指南", spec.label),
                    )
                    .font_weight(weight(600));
                    status_pill(
                        ui,
                        p,
                        if ctx.engine_state.is_active() {
                            Status::Ok
                        } else {
                            Status::Idle
                        },
                        &row_badge,
                    );
                });
                if let Some(msg) = &qs.copied_hint {
                    label(ui, type_scale::SUB, p.ok, msg);
                }
            });
        label(
            ui,
            type_scale::CAPTION,
            p.text_secondary,
            format!("适用工具：{} · {}", spec.typical_clients, spec.usage_note),
        )
        .w_fill();
    });

    // 2. 完整接口地址复制条
    render_endpoint_url_bar(ui, p, display_url, &spec.label, qs, actions);

    // 3. 调用示例工具栏 + 带行号代码块（随左侧协议联动，支持示例模型代入）
    let items = ctx
        .snippets_meta
        .map(|m| m.snippets.as_slice())
        .unwrap_or(&[]);
    let snippet_base = ctx.snippets_meta.map(|m| m.base_url.as_str()).unwrap_or("");
    let norm_want = normalize_protocol_id(proto_id);
    let active_snippet = items
        .iter()
        .find(|s| normalize_protocol_id(&s.protocol_id) == norm_want)
        .or_else(|| items.first());

    if let Some(active_item) = active_snippet {
        let raw_code = if qs.sdk_mode == 1 && !active_item.python_sdk.trim().is_empty() {
            active_item.python_sdk.as_str()
        } else {
            active_item.curl.as_str()
        };
        let expanded = expand_snippet_base_url(raw_code, snippet_base, ctx.base_url);
        let snippet = customize_protocol_snippet(&expanded, qs.selected_model_id.as_deref());

        ui.column().w_fill().gap(8.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    render_model_picker(ui, p, ctx.models, &mut qs.selected_model_id);
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if let Some(idx) =
                            segmented_control(ui, p, &["curl 命令", "Python SDK"], qs.sdk_mode)
                        {
                            qs.sdk_mode = idx;
                            qs.copied_hint = None;
                        }
                        if ui
                            .button("复制示例")
                            .icon(IconName::Copy)
                            .outline()
                            .clicked()
                        {
                            ui.copy_text(&snippet);
                            qs.copied_hint = Some("已复制调用示例".into());
                            actions.push(ProtocolAction::CopyNotice("已复制调用示例".into()));
                        }
                    });
                });

            render_numbered_code_box(ui, p, &snippet);

            label(
                ui,
                type_scale::CAPTION,
                p.text_tertiary,
                "已自动填入本机接口地址 · 密钥占位符请替换为「密钥与访问规则」中创建的完整密钥",
            )
            .w_fill();
        });
    } else {
        let fallback_code = format!(
            "# 接口地址：{display_url}\n\
             # 正在读取或尚未安装协议调用示例插件，可直接使用上述地址与 AI 调用密钥发起请求。"
        );
        render_numbered_code_box(ui, p, &fallback_code);
    }

    // 4. 紧凑 1×N 目标供应商自动打通映射条
    if !ctx.matrix.protocols.is_empty() {
        hairline_h(ui, p);
        ui.column().w_fill().gap(6.0).children(|ui| {
            ui.flow().w_fill().items_center().gap(6.0).children(|ui| {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    "自动打通目标供应商：",
                )
                .font_weight(weight(500));
                for to_id in &ctx.matrix.protocols {
                    let to_spec = protocol_spec(to_id, ctx.catalog, ctx.caps);
                    let cell = ctx.matrix.cell(proto_id, to_id);
                    render_target_mapping_chip(ui, p, &to_spec.short_label, cell);
                }
            });
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                ctx.provider_context,
            )
            .w_fill();
        });
    }
}

fn render_passthrough_quickstart_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    proto_id: &str,
    ctx: &UnifiedQuickstartCtx<'_>,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    let spec = protocol_spec(proto_id, ctx.catalog, ctx.caps);
    let full_url = build_gateway_endpoint_url(ctx.base_url, proto_id, ctx.catalog, ctx.caps);
    let display_url = full_url.as_deref().unwrap_or(ctx.base_url);

    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            ui.row().items_center().gap(8.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, &spec.label).font_weight(weight(600));
                subtle_pill(ui, p, "按原协议直转");
            });
            if let Some(msg) = &qs.copied_hint {
                label(ui, type_scale::SUB, p.ok, msg);
            }
        });

    render_endpoint_url_bar(ui, p, display_url, &spec.label, qs, actions);

    ui.column().w_fill().gap(6.0).children(|ui| {
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            format!("适用场景：{} · {}", spec.typical_clients, spec.usage_note),
        )
        .w_fill();
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "共用同一把 AI 调用密钥，支持多密钥轮换、故障自动切换与转发至远程服务器；一键同步 AI 编程工具时会自动过滤这类非对话模型。",
        )
        .w_fill();
    });
}

fn render_endpoint_url_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    display_url: &str,
    protocol_label: &str,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    ui.row()
        .w_fill()
        .px(12.0)
        .py(8.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container_low))
        .border(1.0, c(p.hairline))
        .items_center()
        .justify_between()
        .gap(10.0)
        .children(|ui| {
            ui.row().w_fill().min_w(0.0).items_center().children(|ui| {
                mono_text(ui, p.text_primary, display_url)
                    .font_weight(weight(500))
                    .selectable()
                    .truncate();
            });
            if ui
                .button("复制地址")
                .icon(IconName::Copy)
                .outline()
                .tooltip(format!("复制完整地址：{display_url}"))
                .clicked()
            {
                ui.copy_text(display_url);
                let msg = format!("已复制 {protocol_label} 接口地址");
                qs.copied_hint = Some(msg.clone());
                actions.push(ProtocolAction::CopyNotice(msg));
            }
        });
}

fn render_empty_protocol_workspace(
    ui: &mut Ui<'_>,
    p: &Palette,
    base_url: &str,
    state: &ProtocolEngineState,
    qs: &mut GatewayQuickStartState,
    actions: &mut Vec<ProtocolAction>,
) {
    empty_state_card(
        ui,
        p,
        IconName::Replace,
        state.engine_title(),
        format!(
            "当前以同协议直连转发模式运行（接口根地址：{base_url}）。安装并启用接口协议转换组件后，即可解锁全协议自动互转与多协议接入示例。"
        ),
        |ui| {
            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                if ui
                    .button("复制接口根地址")
                    .icon(IconName::Copy)
                    .outline()
                    .clicked()
                {
                    ui.copy_text(base_url);
                    qs.copied_hint = Some("已复制网关地址".into());
                    actions.push(ProtocolAction::CopyNotice("已复制 AI 接口根地址".into()));
                }
                if ui.button("前往插件市场安装").primary().clicked() {
                    actions.push(ProtocolAction::OpenPlugins(
                        PluginSection::Marketplace,
                        PluginCategory::Core,
                    ));
                }
            });
        },
    );
    let fallback_code = format!(
        "# 当前未启用跨协议转换组件（同协议直连转发模式）\n\
         # 本地网关根地址：{base_url}\n\
         # 在「插件管理 · 插件市场」安装并启用接口协议转换插件后，此处将自动展示各协议调用示例。"
    );
    render_numbered_code_box(ui, p, &fallback_code);
}

#[allow(clippy::too_many_arguments)]
fn render_bottom_matrix_and_policy(
    ui: &mut Ui<'_>,
    p: &Palette,
    two_col: bool,
    state: &ProtocolEngineState,
    cfg: &ProtocolConfig,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
    actions: &mut Vec<ProtocolAction>,
) {
    let mut render_pair = |ui: &mut Ui<'_>| {
        render_compact_protocol_matrix_card(ui, p, state, matrix, catalog, caps, actions);
        render_compat_policy_card(ui, p, cfg, state, matrix, actions);
    };
    if two_col {
        ui.row()
            .w_fill()
            .items_stretch()
            .gap(16.0)
            .children(&mut render_pair);
    } else {
        ui.column().w_fill().gap(16.0).children(&mut render_pair);
    }
}

fn render_compat_policy_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    cfg: &ProtocolConfig,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    actions: &mut Vec<ProtocolAction>,
) {
    let (_, policy_resp) = outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(10.0)
        .children_with_response(|ui| {
            ui.column().w_fill().gap(2.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "协议兼容策略")
                    .font_weight(weight(600));
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    "跨协议转换降级与诊断行为",
                );
            });
            hairline_h(ui, p);
            render_compat_policy_controls(ui, p, cfg, state, matrix, actions);
        });
    #[cfg(test)]
    super::gateway::LAST_GATEWAY_PROBE.with(|slot| {
        slot.borrow_mut().policy_card_rect = Some(policy_resp.rect());
    });
    #[cfg(not(test))]
    let _ = policy_resp;
}

fn render_model_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    models: &[String],
    selected_model_id: &mut Option<String>,
) {
    let hover_bg = state_layer_hover(p, false);
    let current_text = selected_model_id
        .as_deref()
        .unwrap_or("默认示例模型")
        .to_string();

    let mut trigger = None;
    ui.row().items_center().gap(6.0).children(|ui| {
        label(ui, type_scale::CAPTION, p.text_secondary, "示例模型：");
        let (_, resp) = ui
            .row()
            .min_w(0.0)
            .max_w(240.0)
            .h(26.0)
            .px(9.0)
            .gap(6.0)
            .rounded(size::COMPACT_CONTROL_RADIUS)
            .bg(c(p.canvas))
            .border(1.0, c(p.hairline))
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .children_with_response(|ui| {
                mono_text(ui, p.text_primary, &current_text).truncate();
                ui.icon(IconName::ChevronDown)
                    .size(12.0)
                    .text_color(c(p.text_secondary));
            });
        pointer_on_hover(ui, &resp);
        trigger = Some(resp);
    });

    if let Some(resp) = &trigger {
        ui.popover(resp)
            .side(Side::Bottom)
            .align(Align::Start)
            .w(240.0)
            .children(|ui| {
                bounded_scroll_box(ui, 220.0).gap(3.0).children(|ui| {
                    if models.is_empty() {
                        ui.row().px(9.0).py(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "暂未发现可用模型，将使用示例默认模型",
                            );
                        });
                    } else {
                        for model_id in models {
                            let sel = selected_model_id.as_deref() == Some(model_id.as_str());
                            let (_, item_resp) = ui
                                .row()
                                .w_fill()
                                .px(9.0)
                                .py(6.0)
                                .gap(8.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .when(sel, |r| r.bg(c(p.primary_container)))
                                .when(!sel, |r| r.hover(|s| s.bg(hover_bg)))
                                .items_center()
                                .justify_between()
                                .children_with_response(|ui| {
                                    mono_text(
                                        ui,
                                        if sel {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        model_id,
                                    )
                                    .truncate();
                                    if sel {
                                        ui.icon(IconName::Check)
                                            .size(13.0)
                                            .text_color(c(p.on_primary_container));
                                    }
                                });
                            pointer_on_hover(ui, &item_resp);
                            if item_resp.clicked() {
                                *selected_model_id = Some(model_id.clone());
                                ui.close_popover();
                            }
                        }
                    }
                });
            });
    }
}

fn render_numbered_code_box(ui: &mut Ui<'_>, p: &Palette, code: &str) {
    let line_count = code.lines().count().max(1);
    let line_nums = (1..=line_count)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    ui.row()
        .w_fill()
        .p(14.0)
        .gap(14.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container_low))
        .border(1.0, c(p.hairline))
        .items_start()
        .children(|ui| {
            ui.column().min_w(18.0).items_end().children(|ui| {
                mono_text(ui, p.text_tertiary, &line_nums).tabular_nums(true);
            });
            ui.column().w_fill().min_w(0.0).children(|ui| {
                mono_text(ui, p.text_primary, code).w_fill().selectable();
            });
        });
}

fn render_compact_protocol_matrix_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
    actions: &mut Vec<ProtocolAction>,
) {
    let (_, matrix_resp) = outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(10.0)
        .children_with_response(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            "对话协议兼容矩阵 (4×4)",
                        )
                        .font_weight(weight(600));
                        status_pill(ui, p, state.status(), state.pill_label());
                    });

                    let (_, link_resp) = ui
                        .row()
                        .px(6.0)
                        .py(3.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .hover(|s| s.bg(state_layer_hover(p, false)))
                        .items_center()
                        .gap(4.0)
                        .children_with_response(|ui| {
                            label(ui, type_scale::CAPTION, p.info, "查看引擎与遥测 →")
                                .font_weight(weight(500));
                        });
                    pointer_on_hover(ui, &link_resp);
                    if link_resp.clicked() {
                        actions.push(ProtocolAction::OpenMatrixDrawer);
                    }
                });

            if matrix.protocols.is_empty() {
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前仅支持同协议直接转发；在插件市场启用接口协议转换组件后即可解锁全向互转。",
                )
                .w_fill();
                return;
            }

            // 紧凑 4×4 表格
            ui.column()
                .w_fill()
                .rounded(size::COMPACT_TRACK_RADIUS)
                .border(1.0, c(p.hairline))
                .children(|ui| {
                    ui.row().w_fill().px(1.0).pt(1.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(9.0)
                            .py(6.0)
                            .bg(c(p.surface_container_low))
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                ui.row().w(84.0).min_w(0.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "请求 \\ 供应商",
                                    );
                                });
                                for to in &matrix.protocols {
                                    let spec = protocol_spec(to, catalog, caps);
                                    let short = compact_matrix_col_label(&spec.short_label);
                                    ui.row().w_fill().min_w(0.0).center().children(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_primary, short)
                                            .font_weight(weight(600))
                                            .truncate();
                                    });
                                }
                            });
                    });

                    for from in &matrix.protocols {
                        let from_spec = protocol_spec(from, catalog, caps);
                        let row_short = compact_matrix_col_label(&from_spec.short_label);
                        hairline_h(ui, p);
                        ui.row()
                            .w_fill()
                            .px(10.0)
                            .py(6.0)
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                ui.row().w(84.0).min_w(0.0).children(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_primary, row_short)
                                        .font_weight(weight(500))
                                        .truncate();
                                });
                                for to in &matrix.protocols {
                                    let cell = matrix.cell(from, to);
                                    ui.row().w_fill().min_w(0.0).center().children(|ui| {
                                        render_compact_matrix_badge(ui, p, cell);
                                    });
                                }
                            });
                    }
                });

            let note = catalog
                .map(|c| c.matrix_note.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("协议相同时优先直接转发，协议不同时自动互转请求与流式响应。");
            label(ui, type_scale::CAPTION, p.text_tertiary, note).w_fill();
        });
    #[cfg(test)]
    super::gateway::LAST_GATEWAY_PROBE.with(|slot| {
        slot.borrow_mut().matrix_card_rect = Some(matrix_resp.rect());
    });
    #[cfg(not(test))]
    let _ = matrix_resp;
}

fn compact_matrix_col_label(raw: &str) -> &str {
    raw.strip_prefix("OpenAI ")
        .or_else(|| raw.strip_prefix("Google "))
        .unwrap_or(raw)
}

fn render_compact_matrix_badge(ui: &mut Ui<'_>, p: &Palette, cell: MatrixCell) {
    let (fg, bg) = match cell {
        MatrixCell::Passthrough => (p.text_secondary, c(p.surface_container_high)),
        MatrixCell::TranslateStreaming => (p.ok, c(p.ok_soft)),
        MatrixCell::TranslateSyncOnly => (p.warn, c(p.warn_soft)),
        MatrixCell::Unsupported => (p.text_tertiary, c_alpha(p.surface_container_high, 0.5)),
    };
    ui.row()
        .px(7.0)
        .py(2.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(bg)
        .center()
        .children(|ui| {
            ui.text(cell.label())
                .text_size(11.0)
                .font_weight(weight(500))
                .line_height(14.0)
                .text_color(c(fg))
                .truncate();
        });
}
