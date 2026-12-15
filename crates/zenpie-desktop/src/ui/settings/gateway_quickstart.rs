//! Tab 2「快速接入代码（curl / SDK）」工作区：
//! 调用示例卡片（协议切换 + curl/Python 切换 + 代入密钥/示例模型选择器 + 带行号代码块）、
//! 以及底部左右并排的「各协议接口路径」与「对话协议兼容矩阵 (4×4)」。

use cpui::{Align, Side, Ui};
use cpui_icons::IconName;

use super::keys_zones::outlined_card;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, label, mono_chip, mono_text, pointer_on_hover,
    segmented_control, state_layer_hover, status_pill, weight,
};
use crate::ui::protocol::{
    MatrixCell, ProtocolCatalogMeta, ProtocolMatrixModel, build_gateway_endpoint_url,
    canonical_chat_protocol_label, expand_snippet_base_url, normalize_gateway_base_url,
    protocol_spec, resolve_engine_state,
};

/// Tab 2 本地交互状态（存储于 `GatewayPageState`）。
#[derive(Debug, Clone, Default)]
pub(super) struct GatewayQuickStartState {
    pub(super) format_tab: usize,
    pub(super) sdk_mode: usize,
    pub(super) selected_model_id: Option<String>,
    pub(super) copied_hint: Option<String>,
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

fn display_chat_protocols(
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
) -> Vec<String> {
    if !matrix.protocols.is_empty() {
        return matrix.protocols.clone();
    }
    catalog
        .map(|cat| {
            cat.protocols
                .iter()
                .filter(|p| !p.category.eq_ignore_ascii_case("passthrough"))
                .map(|p| p.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

impl ShellView {
    /// 渲染 Tab 2「快速接入代码（curl / SDK）」完整工作区。
    pub(super) fn gateway_quickstart_tab(
        &mut self,
        ui: &mut Ui<'_>,
        base_url: &str,
        qs: &mut GatewayQuickStartState,
    ) -> Option<String> {
        let p = self.palette;
        let (content_w, scale) = self.gateway_content_metrics(ui);
        let two_col = content_w >= 880.0 * scale;
        let live = self.live.as_ref()?;

        let snippets_meta = live.protocol_snippets.clone();
        let catalog = live.protocol_catalog.clone();
        let caps = live.protocol.capabilities.clone();
        let installed = live
            .local_plugins
            .as_ref()
            .map(|lp| lp.installed.clone())
            .unwrap_or_default();
        let connected = live.overview.is_some() || live.snapshot_loaded;
        let engine_state = resolve_engine_state(&live.protocol, &installed, connected);
        let matrix = ProtocolMatrixModel::from_capabilities(caps.as_ref(), catalog.as_ref());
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

        let mut copy_notice: Option<String> = None;
        let mut goto_routing = false;

        // 1. 顶部主卡：调用示例（curl 与官方 SDK）
        if let Some(notice) = render_quickstart_snippets_card(
            ui,
            &p,
            SnippetsCardCtx {
                base_url: &normalized_base,
                snippets_meta: snippets_meta.as_ref(),
                models: &models,
            },
            qs,
        ) {
            copy_notice = Some(notice);
        }

        // 2. 下方双栏卡片：宽屏左右等高对齐，中窄窗口自动切换为满宽纵向堆叠，防止路径与 4×4 矩阵挤压
        let mut render_bottom_cards = |ui: &mut Ui<'_>| {
            if let Some(notice) = render_protocol_endpoints_card(
                ui,
                &p,
                &normalized_base,
                &matrix,
                catalog.as_ref(),
                caps.as_ref(),
            ) {
                copy_notice = Some(notice);
            }
            if render_compact_protocol_matrix_card(
                ui,
                &p,
                &engine_state,
                &matrix,
                catalog.as_ref(),
                caps.as_ref(),
            ) {
                goto_routing = true;
            }
        };
        if two_col {
            ui.row()
                .w_fill()
                .items_stretch()
                .gap(16.0)
                .children(&mut render_bottom_cards);
        } else {
            ui.column()
                .w_fill()
                .gap(16.0)
                .children(&mut render_bottom_cards);
        }

        if goto_routing {
            self.open_protocol_details();
        }

        copy_notice
    }
}

struct SnippetsCardCtx<'a> {
    base_url: &'a str,
    snippets_meta: Option<&'a crate::ui::protocol::ProtocolSnippetsMeta>,
    models: &'a [String],
}

fn render_quickstart_snippets_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: SnippetsCardCtx<'_>,
    qs: &mut GatewayQuickStartState,
) -> Option<String> {
    let SnippetsCardCtx {
        base_url,
        snippets_meta,
        models,
    } = ctx;
    let items = snippets_meta.map(|m| m.snippets.as_slice()).unwrap_or(&[]);
    let snippet_base = snippets_meta.map(|m| m.base_url.as_str()).unwrap_or("");
    let mut copied_notice: Option<String> = None;

    outlined_card(ui, p).p(18.0).gap(12.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                label(
                    ui,
                    type_scale::GROUP,
                    p.text_primary,
                    "调用示例（curl 与官方 SDK）",
                )
                .font_weight(weight(600));
                if let Some(msg) = &qs.copied_hint {
                    label(ui, type_scale::SUB, p.ok, msg);
                }
            });

        if items.is_empty() {
            let fallback_code = format!(
                "# 当前未启用跨协议转换组件（同协议直连转发模式）\n\
                 # 本地网关根地址：{base_url}\n\
                 # 在「插件管理 · 插件市场」安装并启用接口协议转换插件后，此处将自动展示各协议调用示例。"
            );
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "当前以同协议直连转发模式运行；安装接口协议转换插件后即可切换多协议调用代码。",
                        )
                        .w_fill();
                    });
                    if ui
                        .button("复制网关地址")
                        .icon(IconName::Copy)
                        .outline()
                        .clicked()
                    {
                        ui.copy_text(base_url);
                        qs.copied_hint = Some("已复制网关地址".into());
                        copied_notice = Some("已复制网关地址".into());
                    }
                });
            render_numbered_code_box(ui, p, &fallback_code);
            return;
        }

        if qs.format_tab >= items.len() {
            qs.format_tab = 0;
        }
        let tab_labels: Vec<&str> = items
            .iter()
            .map(|s| {
                if let Some(canon) = canonical_chat_protocol_label(&s.protocol_id) {
                    return canon;
                }
                let short = s.short_label.trim();
                if !short.is_empty() {
                    short
                } else if !s.label.trim().is_empty() {
                    s.label.trim()
                } else {
                    s.protocol_id.as_str()
                }
            })
            .collect();

        let active_item = &items[qs.format_tab];
        let raw_code = if qs.sdk_mode == 1 && !active_item.python_sdk.trim().is_empty() {
            active_item.python_sdk.as_str()
        } else {
            active_item.curl.as_str()
        };
        let expanded = expand_snippet_base_url(raw_code, snippet_base, base_url);
        let snippet = customize_protocol_snippet(&expanded, qs.selected_model_id.as_deref());

        // 工具栏行：4 协议切换 | curl/Python 切换 + 复制示例
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                if let Some(idx) = segmented_control(ui, p, &tab_labels, qs.format_tab) {
                    qs.format_tab = idx;
                    qs.copied_hint = None;
                }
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
                        copied_notice = Some("已复制调用示例".into());
                    }
                });
            });

        // 轻量代入条：示例模型选择 + 本机地址与密钥替换提示
        ui.row()
            .w_fill()
            .px(12.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                render_model_picker(ui, p, models, &mut qs.selected_model_id);
                ui.row().flex_wrap().items_center().gap(10.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.ok, "已自动填入本机接口地址")
                        .font_weight(weight(500));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "· 密钥占位符请替换为创建时保存的完整密钥",
                    );
                });
            });

        render_numbered_code_box(ui, p, &snippet);
    });

    copied_notice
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
            .max_w(260.0)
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

fn render_protocol_endpoints_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    base_url: &str,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&zenpie_api::ProtocolCapabilities>,
) -> Option<String> {
    let protos = display_chat_protocols(matrix, catalog);
    let mut copy_notice: Option<String> = None;

    outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(8.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "各协议接口路径")
                            .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "共用同一 AI 接口端口",
                        );
                    });
                });

            if protos.is_empty() {
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("当前未启用接口协议转换组件，可直接向 {base_url} 发送同协议请求。"),
                )
                .w_fill();
                return;
            }

            for (idx, proto_id) in protos.iter().enumerate() {
                let spec = protocol_spec(proto_id, catalog, caps);
                let full_url = build_gateway_endpoint_url(base_url, proto_id, catalog, caps);
                if idx > 0 {
                    hairline_h(ui, p);
                }
                ui.row()
                    .w_fill()
                    .py(3.0)
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.row().w(136.0).min_w(0.0).items_center().children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, &spec.label)
                                .font_weight(weight(600))
                                .truncate();
                        });
                        ui.row().w_fill().min_w(0.0).items_center().children(|ui| {
                            mono_chip(ui, p, &spec.method_path);
                        });
                        if let Some(url) = &full_url
                            && ui
                                .button("复制路径")
                                .icon(IconName::Copy)
                                .outline()
                                .icon_only()
                                .tooltip(format!("复制完整地址：{url}"))
                                .clicked()
                        {
                            ui.copy_text(url);
                            copy_notice = Some(format!("已复制 {} 接口地址", spec.label));
                        }
                    });
            }
        });

    copy_notice
}

fn render_compact_protocol_matrix_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &crate::ui::protocol::ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&zenpie_api::ProtocolCapabilities>,
) -> bool {
    let mut goto_routing = false;

    outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(8.0)
        .children(|ui| {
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
                            label(ui, type_scale::CAPTION, p.info, "前往路由与转发 →")
                                .font_weight(weight(500));
                        });
                    pointer_on_hover(ui, &link_resp);
                    if link_resp.clicked() {
                        goto_routing = true;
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
                    // 表头行（外层 px(1.0) / pt(1.0) 保护外框 1px 边框不被背景遮挡）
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

            label(
                ui,
                type_scale::CAPTION,
                p.text_tertiary,
                "协议相同时优先直接转发，协议不同时自动互转请求与流式响应。",
            )
            .w_fill();
        });

    goto_routing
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
