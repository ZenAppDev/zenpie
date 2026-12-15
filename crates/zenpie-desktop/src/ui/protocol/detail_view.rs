//! Right-pane protocol detail workspace for Tab 2 (`协议兼容`) inside `PageId::Routing`:
//! - Chat protocol onboarding header, full copyable endpoint URL, unified auth & agent-sync
//!   shortcuts, `1×N` target provider mapping chips, synced curl/Python snippets, and compact
//!   compatibility policy strip
//! - Non-chat passthrough endpoint detail view and empty-state guidance card.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode, protocol_headers};

use super::matrix_view::ProtocolAction;
use super::{
    MatrixCell, ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel,
    ProtocolSnippetsMeta, ProtocolSnippetsView, build_gateway_endpoint_url,
    format_protocol_row_badge, protocol_spec,
};
use crate::pages::Status;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, empty_state_card, hairline_h, label, mono_text, section_heading, segmented_control,
    status_pill, subtle_pill, tonal_section, weight,
};

pub(super) struct ChatDetailArgs<'a> {
    pub(super) proto_id: &'a str,
    pub(super) base_url: &'a str,
    pub(super) cfg: &'a ProtocolConfig,
    pub(super) state: &'a ProtocolEngineState,
    pub(super) matrix: &'a ProtocolMatrixModel,
    pub(super) catalog: Option<&'a ProtocolCatalogMeta>,
    pub(super) caps: Option<&'a ProtocolCapabilities>,
    pub(super) snippets: Option<&'a ProtocolSnippetsMeta>,
    pub(super) provider_context: &'a str,
}

pub(super) fn render_chat_protocol_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    args: ChatDetailArgs<'_>,
    actions: &mut Vec<ProtocolAction>,
) {
    let spec = protocol_spec(args.proto_id, args.catalog, args.caps);
    let full_url =
        build_gateway_endpoint_url(args.base_url, args.proto_id, args.catalog, args.caps);
    let row_badge = format_protocol_row_badge(args.matrix, args.proto_id, args.state.is_active());

    // 1. Header
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(10.0)
        .children(|ui| {
            ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                label(
                    ui,
                    type_scale::GROUP,
                    p.text_primary,
                    format!("{} 接入指南", spec.label),
                )
                .text_size(17.0)
                .font_weight(weight(600));
                status_pill(
                    ui,
                    p,
                    if args.state.is_active() {
                        Status::Ok
                    } else {
                        Status::Idle
                    },
                    &row_badge,
                );
            });
            if ui.button("查看完整 4×4 矩阵").outline().clicked() {
                actions.push(ProtocolAction::OpenMatrixDrawer);
            }
        });

    // 2. Endpoint & Auth quick card
    tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(180.0).gap(3.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "接口地址");
                    let display_url = full_url.as_deref().unwrap_or(args.base_url);
                    mono_text(ui, p.text_primary, display_url)
                        .font_weight(weight(600))
                        .selectable()
                        .w_fill();
                });
                let copy_target = full_url.as_deref().unwrap_or(args.base_url);
                if ui
                    .button("复制地址")
                    .icon(IconName::Copy)
                    .primary()
                    .clicked()
                {
                    ui.copy_text(copy_target);
                    actions.push(ProtocolAction::CopyNotice(format!(
                        "已复制 {} 接口地址",
                        spec.label
                    )));
                }
            });

        hairline_h(ui, p);

        ui.column().w_fill().gap(6.0).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_tertiary, "适用工具：");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!("{} · {}", spec.typical_clients, spec.usage_note),
                    );
                });

            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_tertiary, "鉴权方式：");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            "共用统一 AI 调用密钥，或直接一键同步到本机 AI 工具",
                        );
                    });
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if ui.button("AI 工具同步").outline().clicked() {
                            actions.push(ProtocolAction::Goto(PageId::Agents));
                        }
                        if ui.button("管理 AI 密钥").ghost().clicked() {
                            actions.push(ProtocolAction::Goto(PageId::Gateway));
                        }
                    });
                });
        });
    });

    // 3. 1×N target provider mapping
    if !args.matrix.protocols.is_empty() {
        ui.column().w_fill().gap(8.0).children(|ui| {
            section_heading(
                ui,
                p,
                IconName::Replace,
                format!(
                    "已自动打通的目标供应商（1×{} 映射）",
                    args.matrix.protocols.len()
                ),
                |_| {},
            );
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "使用 {} 协议的客户端请求可无缝调用以下各类供应商接口：",
                    spec.short_label
                ),
            );
            ui.flow().w_fill().gap(8.0).children(|ui| {
                for to_id in &args.matrix.protocols {
                    let to_spec = protocol_spec(to_id, args.catalog, args.caps);
                    let cell = args.matrix.cell(args.proto_id, to_id);
                    render_target_mapping_chip(ui, p, &to_spec.short_label, cell);
                }
            });
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                args.provider_context,
            );
        });
    }

    // 4. Protocol-synced code snippets
    if let Some(notice) = ProtocolSnippetsView::render_for_protocol_with_copy_notice(
        ui,
        p,
        args.base_url,
        args.snippets,
        Some(args.proto_id),
    ) {
        actions.push(ProtocolAction::CopyNotice(notice.into()));
    }

    // 5. Compact compatibility policy bar
    render_compat_block(ui, p, args.cfg, args.state, args.matrix, actions);
}

fn render_target_mapping_chip(ui: &mut Ui<'_>, p: &Palette, target_label: &str, cell: MatrixCell) {
    let (icon, fg, bg, mode_text) = match cell {
        MatrixCell::Passthrough => (
            IconName::Check,
            p.text_primary,
            c(p.surface_container_high),
            "原生直连",
        ),
        MatrixCell::TranslateStreaming => (IconName::Check, p.ok, c(p.ok_soft), "流式互转"),
        MatrixCell::TranslateSyncOnly => (IconName::Warning, p.warn, c(p.warn_soft), "非流式转换"),
        MatrixCell::Unsupported => (
            IconName::Close,
            p.text_tertiary,
            c_alpha(p.surface_container_high, 0.55),
            "暂不支持",
        ),
    };
    ui.row()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(bg)
        .items_center()
        .children(|ui| {
            ui.icon(icon).size(13.0).text_color(c(fg));
            label(ui, type_scale::SUB, fg, target_label).font_weight(weight(600));
            label(ui, type_scale::CAPTION, fg, format!("· {mode_text}"));
        });
}

pub(super) fn render_passthrough_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    proto_id: &str,
    base_url: &str,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
    actions: &mut Vec<ProtocolAction>,
) {
    let spec = protocol_spec(proto_id, catalog, caps);
    let full_url = build_gateway_endpoint_url(base_url, proto_id, catalog, caps);

    ui.row().w_fill().items_center().gap(8.0).children(|ui| {
        label(ui, type_scale::GROUP, p.text_primary, &spec.label)
            .text_size(17.0)
            .font_weight(weight(600));
        subtle_pill(ui, p, "按原协议直转");
    });

    tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(180.0).gap(3.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_tertiary, "接口地址");
                    let display_url = full_url.as_deref().unwrap_or(base_url);
                    mono_text(ui, p.text_primary, display_url)
                        .font_weight(weight(600))
                        .selectable()
                        .w_fill();
                });
                let copy_target = full_url.as_deref().unwrap_or(base_url);
                if ui
                    .button("复制地址")
                    .icon(IconName::Copy)
                    .primary()
                    .clicked()
                {
                    ui.copy_text(copy_target);
                    actions.push(ProtocolAction::CopyNotice(format!(
                        "已复制 {} 接口地址",
                        spec.label
                    )));
                }
            });

        hairline_h(ui, p);
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            format!("适用场景：{} · {}", spec.typical_clients, spec.usage_note),
        );
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "共用同一把 AI 调用密钥，支持多密钥轮换、故障自动切换与转发至远程服务器；同步 AI 编程工具时会自动过滤这类非对话模型。",
        );
        ui.row().w_fill().justify_end().children(|ui| {
            if ui.button("管理 AI 密钥").outline().clicked() {
                actions.push(ProtocolAction::Goto(PageId::Gateway));
            }
        });
    });
}

pub(super) fn render_protocol_empty_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    base_url: &str,
    state: &ProtocolEngineState,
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
            ui.row().items_center().gap(8.0).children(|ui| {
                if ui
                    .button("复制接口根地址")
                    .icon(IconName::Copy)
                    .outline()
                    .clicked()
                {
                    ui.copy_text(base_url);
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
}

fn render_compat_block(
    ui: &mut Ui<'_>,
    p: &Palette,
    cfg: &ProtocolConfig,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    actions: &mut Vec<ProtocolAction>,
) {
    let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;
    let strict_supported = !state.is_active() || matrix.supports_strict;
    let mut expose_warn = cfg.expose_warning_header;

    tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "参数不兼容时的处理")
                        .font_weight(weight(600));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "尽量兼容会自动忽略目标协议不支持的专属参数以保证正常回复；严格校验则直接返回 400。",
                    );
                });
                if strict_supported {
                    if let Some(idx) = segmented_control(
                        ui,
                        p,
                        &["尽量兼容", "严格校验"],
                        usize::from(is_strict),
                    ) {
                        actions.push(ProtocolAction::SaveProtocol(ProtocolConfig {
                            lossy_mode: if idx == 1 {
                                ProtocolLossyMode::Strict
                            } else {
                                ProtocolLossyMode::BestEffort
                            },
                            ..cfg.clone()
                        }));
                    }
                } else {
                    subtle_pill(ui, p, "当前组件仅支持尽量兼容");
                }
            });

        hairline_h(ui, p);

        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "在响应头附带转换提示")
                        .font_weight(weight(500));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!(
                            "参数降级时在响应头附加 {} 方便排查。",
                            protocol_headers::TRANSLATION_WARNINGS
                        ),
                    );
                });
                if ui.switch(&mut expose_warn, "").changed() {
                    actions.push(ProtocolAction::SaveProtocol(ProtocolConfig {
                        expose_warning_header: expose_warn,
                        ..cfg.clone()
                    }));
                }
            });
    });
}
