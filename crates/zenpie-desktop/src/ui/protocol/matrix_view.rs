//! Inline `4×4` interface protocol compatibility workspace (`接口协议兼容 (4×4)` tab on
//! `PageId::Routing`, plus compact matrix card reused by `ui/settings.rs`).

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode, protocol_headers};

use super::snippets::render_inline_4x4_matrix;
use super::{
    ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel, ProtocolSnippetsView,
    ProtocolSpec, build_gateway_endpoint_url, format_capability_summary, format_protocol_row_badge,
    format_runtime_stats, installed_protocol_plugins, normalize_gateway_base_url, protocol_spec,
    resolve_engine_state, summarize_configured_provider_protocols,
};
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, hairline_v, label, metric_text, mono_chip, section_heading,
    segmented_control, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::models::RoutingSection;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::render_plugin_icon;

/// Strict left-aligned label column width shared by chat & passthrough endpoint tables.
pub(in crate::ui) const PROTOCOL_ENDPOINT_LEFT_COL_W: f32 = 204.0;
/// Fixed right-aligned copy button column width for endpoint rows.
pub(in crate::ui) const PROTOCOL_ENDPOINT_COPY_COL_W: f32 = 118.0;

fn render_endpoint_detail_and_copy(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: &ProtocolSpec,
    full_url: Option<&str>,
    actions: &mut Vec<ProtocolAction>,
) {
    ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
        ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
            mono_chip(ui, p, &spec.method_path);
        });
        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            format!("{} · {}", spec.typical_clients, spec.usage_note),
        )
        .w_fill();
    });

    if let Some(url) = full_url {
        ui.row()
            .w(PROTOCOL_ENDPOINT_COPY_COL_W)
            .justify_end()
            .children(|ui| {
                if ui.button("复制地址").icon(IconName::Copy).ghost().clicked() {
                    ui.copy_text(url);
                    actions.push(ProtocolAction::CopyNotice(format!(
                        "已复制 {} 接口地址",
                        spec.label
                    )));
                }
            });
    }
}

fn endpoint_list_protocols(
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

fn passthrough_list_protocols(
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) -> Vec<String> {
    if let Some(cat) = catalog {
        let items: Vec<String> = cat
            .protocols
            .iter()
            .filter(|p| p.category.eq_ignore_ascii_case("passthrough"))
            .map(|p| p.id.clone())
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    if let Some(caps) = caps {
        let pair_set: std::collections::BTreeSet<String> = caps
            .pairs
            .iter()
            .flat_map(|p| [p.from.as_str(), p.to.as_str()])
            .map(super::normalize_protocol_id)
            .collect();
        let items: Vec<String> = caps
            .protocols
            .iter()
            .map(|p| super::normalize_protocol_id(p))
            .filter(|p| !p.is_empty() && !pair_set.contains(p))
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    Vec::new()
}

enum ProtocolAction {
    EnablePlugin(String),
    DisablePlugin(String),
    OpenPlugins(PluginSection, PluginCategory),
    Goto(PageId),
    SaveProtocol(ProtocolConfig),
    CopyNotice(String),
}

impl ShellView {
    /// Jump directly to the inline `接口协议兼容 (4×4)` tab on `PageId::Routing`.
    pub fn open_protocol_details(&mut self) {
        self.models_ui.routing_section = RoutingSection::Protocol;
        self.goto(PageId::Routing);
    }

    /// Compact `4×4` format compatibility summary card reused on `PageId::Gateway` (`ui/settings.rs`).
    pub(in crate::ui) fn render_protocol_matrix_card(&self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let installed = live
            .local_plugins
            .as_ref()
            .map(|s| s.installed.as_slice())
            .unwrap_or(&[]);
        let connected = live.overview.is_some() || live.snapshot_loaded;
        let state = resolve_engine_state(&live.protocol, installed, connected);
        let catalog = live.protocol_catalog.as_ref();
        let caps = live.protocol.capabilities.as_ref();
        let matrix = ProtocolMatrixModel::from_capabilities(caps, catalog);
        let cap_summary = format_capability_summary(&state, &matrix);
        let stats_note = format_runtime_stats(&live.protocol, state.is_active());

        ui.column().w_fill().gap(12.0).children(|ui| {
            tonal_section(ui, &p).p(14.0).gap(8.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                            dot(ui, &p, state.status());
                            label(ui, type_scale::BODY, p.text_primary, state.engine_title())
                                .font_weight(weight(600));
                            status_pill(ui, &p, state.status(), state.pill_label());
                        });
                        label(ui, type_scale::SUB, p.text_secondary, &stats_note);
                    });
                label(ui, type_scale::SUB, p.text_secondary, &cap_summary);
            });
            render_inline_4x4_matrix(ui, &p, &state, &matrix, catalog, caps);
        });
    }

    /// Full inline `接口协议兼容` workspace rendered inside `PageId::Routing`.
    pub(in crate::ui) fn protocol_translation_section(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let cfg = live.protocol.config.clone();
        let connected = live.overview.is_some();
        let base_url = live
            .overview
            .as_ref()
            .map(|ov| normalize_gateway_base_url(&ov.status.inference_addr))
            .unwrap_or_else(|| normalize_gateway_base_url(&live.local_inference_url));
        live.ensure_protocol_meta_loaded(&base_url);
        let installed = live
            .local_plugins
            .as_ref()
            .map(|lp| lp.installed.as_slice())
            .unwrap_or(&[]);
        let ext_plugins: Vec<InstalledPluginRow> = installed_protocol_plugins(installed)
            .into_iter()
            .cloned()
            .collect();

        let state = resolve_engine_state(&live.protocol, installed, connected);
        let catalog = live.protocol_catalog.as_ref();
        let snippets = live.protocol_snippets.as_ref();
        let caps = live.protocol.capabilities.as_ref();
        let matrix = ProtocolMatrixModel::from_capabilities(caps, catalog);
        let cap_summary = format_capability_summary(&state, &matrix);
        let stats_note = format_runtime_stats(&live.protocol, state.is_active());
        let provider_context = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &matrix.protocols,
            catalog,
            caps,
        );
        let max_instances = if live.protocol.max_instances > 0 {
            live.protocol.max_instances
        } else {
            cfg.max_instances
        };
        let translations_ok = live.protocol.translations_ok;
        let translations_failed = live.protocol.translations_failed;
        let active_streams = live.protocol.active_streams;
        let generation = live.protocol.generation;

        let mut actions: Vec<ProtocolAction> = Vec::new();

        ui.column().w_fill().gap(18.0).children(|ui| {
            // 1. Engine overview & 3-column telemetry strip
            tonal_section(ui, &p).p(16.0).gap(12.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                            dot(ui, &p, state.status());
                            label(ui, type_scale::BODY, p.text_primary, state.engine_title())
                                .font_weight(weight(600));
                            status_pill(ui, &p, state.status(), state.pill_label());
                            label(ui, type_scale::SUB, p.text_secondary, &cap_summary);
                        });
                        ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, &stats_note);
                            if let Some(gen_num) = generation {
                                subtle_pill(ui, &p, format!("配置版本 #{gen_num}"));
                            }
                        });
                    });

                hairline_h(ui, &p);

                ui.row().w_fill().pt(4.0).children(|ui| {
                    render_stat_cell(
                        ui,
                        &p,
                        false,
                        "累计转换请求",
                        &translations_ok.to_string(),
                        &if translations_failed > 0 {
                            format!("失败 {translations_failed} 次")
                        } else {
                            "不同协议自动互转次数".into()
                        },
                    );
                    render_stat_cell(
                        ui,
                        &p,
                        true,
                        "当前活跃流",
                        &active_streams.to_string(),
                        &format!("并发上限 {max_instances}"),
                    );
                    render_stat_cell(
                        ui,
                        &p,
                        true,
                        "不兼容参数处理",
                        if cfg.lossy_mode == ProtocolLossyMode::Strict {
                            "严格校验"
                        } else {
                            "尽量兼容"
                        },
                        if matrix.supports_strict {
                            "支持双档切换"
                        } else {
                            "仅支持尽量兼容"
                        },
                    );
                });

                if let ProtocolEngineState::ExternalDisabled { installed_ids } = &state {
                    ui.row()
                        .w_fill()
                        .px(12.0)
                        .py(10.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.warn_soft))
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .min_w(220.0)
                                .items_center()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.icon(IconName::Warning).size(15.0).text_color(c(p.warn));
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_primary,
                                        format!(
                                            "已安装外部协议转换组件（{}）但当前未启用；启用该组件后即可恢复跨协议自动互转。",
                                            installed_ids.join("、")
                                        ),
                                    )
                                    .w_fill();
                                });
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                if let Some(pid) = installed_ids.first()
                                    && ui.button("启用组件").primary().clicked()
                                {
                                    actions.push(ProtocolAction::EnablePlugin(pid.clone()));
                                }
                                if ui.button("核心组件管理").outline().clicked() {
                                    actions.push(ProtocolAction::OpenPlugins(
                                        PluginSection::Installed,
                                        PluginCategory::Core,
                                    ));
                                }
                            });
                        });
                }
            });

            // 2. Inline format compatibility matrix
            render_inline_4x4_matrix(ui, &p, &state, &matrix, catalog, caps);

            // 3. Copyable local AI endpoint URLs (strictly 164px left column)
            render_endpoints_block(
                ui,
                &p,
                EndpointsBlockArgs {
                    base_url: &base_url,
                    state: &state,
                    matrix: &matrix,
                    catalog,
                    caps,
                    provider_context: &provider_context,
                },
                &mut actions,
            );

            // 4. Inline curl / Python SDK snippets
            if let Some(notice) =
                ProtocolSnippetsView::render_with_copy_notice(ui, &p, &base_url, snippets)
            {
                actions.push(ProtocolAction::CopyNotice(notice.into()));
            }

            // 5. Compatibility mode switch
            render_compat_block(ui, &p, &cfg, &state, &matrix, &mut actions);

            // 6. Non-chat direct-forwarding endpoints (strictly 164px left column)
            render_passthrough_block(ui, &p, &base_url, catalog, caps, &mut actions);

            // 7. Core format component slot card
            render_slot_block(ui, &p, live, &state, &ext_plugins, &mut actions);
        });

        for action in actions {
            match action {
                ProtocolAction::EnablePlugin(id) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SwitchExclusive {
                            id,
                            slot: "protocol".into(),
                            host: PluginHost::Gateway,
                        });
                    }
                }
                ProtocolAction::DisablePlugin(id) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SetPluginEnabled {
                            id,
                            host: PluginHost::Gateway,
                            enabled: false,
                        });
                    }
                }
                ProtocolAction::OpenPlugins(section, category) => {
                    self.open_plugins(section, category);
                }
                ProtocolAction::Goto(page) => {
                    self.goto(page);
                }
                ProtocolAction::SaveProtocol(next_cfg) => {
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SaveProtocol(next_cfg));
                    }
                }
                ProtocolAction::CopyNotice(msg) => {
                    if let Some(live) = &mut self.live {
                        live.message = Some(msg.clone());
                    }
                    self.push_toast(msg, false);
                }
            }
        }
    }
}

fn render_stat_cell(
    ui: &mut Ui<'_>,
    p: &Palette,
    divider: bool,
    title: &str,
    value: &str,
    note: &str,
) {
    if divider {
        hairline_v(ui, p);
    }
    ui.column()
        .w_fill()
        .min_w(0.0)
        .px(14.0)
        .gap(2.0)
        .children(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, title);
            metric_text(ui, p.text_primary, value);
            label(ui, type_scale::SUB, p.text_tertiary, note);
        });
}

struct EndpointsBlockArgs<'a> {
    base_url: &'a str,
    state: &'a ProtocolEngineState,
    matrix: &'a ProtocolMatrixModel,
    catalog: Option<&'a ProtocolCatalogMeta>,
    caps: Option<&'a ProtocolCapabilities>,
    provider_context: &'a str,
}

fn render_endpoints_block(
    ui: &mut Ui<'_>,
    p: &Palette,
    args: EndpointsBlockArgs<'_>,
    actions: &mut Vec<ProtocolAction>,
) {
    let EndpointsBlockArgs {
        base_url,
        state,
        matrix,
        catalog,
        caps,
        provider_context,
    } = args;
    let display_protos = endpoint_list_protocols(matrix, catalog);
    ui.column().w_fill().gap(8.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Globe,
            "AI 接口地址与一键复制",
            |ui| {
                ui.row()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        if ui
                            .button("复制 AI 接口根地址")
                            .icon(IconName::Copy)
                            .outline()
                            .clicked()
                        {
                            ui.copy_text(base_url);
                            actions
                                .push(ProtocolAction::CopyNotice("已复制 AI 接口根地址".into()));
                        }
                        if ui.button("AI 工具同步").ghost().clicked() {
                            actions.push(ProtocolAction::Goto(PageId::Agents));
                        }
                        if ui.button("AI 调用密钥").ghost().clicked() {
                            actions.push(ProtocolAction::Goto(PageId::Gateway));
                        }
                    });
            },
        );

        tonal_section(ui, p).children(|ui| {
            if display_protos.is_empty() {
                ui.row().w_fill().px(14.0).py(12.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "当前未启用接口协议转换插件，可直接将同协议客户端接入 {base_url}；安装接口协议转换插件后即可显示全协议端点列表。"
                        ),
                    )
                    .w_fill();
                });
            }
            for (idx, proto_id) in display_protos.iter().enumerate() {
                let spec = protocol_spec(proto_id, catalog, caps);
                let full_url = build_gateway_endpoint_url(base_url, proto_id, catalog, caps);
                let row_badge = format_protocol_row_badge(matrix, proto_id, state.is_active());
                if idx > 0 {
                    hairline_h(ui, p);
                }
                ui.key(proto_id, |ui| {
                    ui.row()
                        .w_fill()
                        .px(14.0)
                        .py(10.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column()
                                .w(PROTOCOL_ENDPOINT_LEFT_COL_W)
                                .min_w(0.0)
                                .gap(2.0)
                                .children(|ui| {
                                    label(ui, type_scale::BODY, p.text_primary, &spec.label)
                                        .font_weight(weight(600))
                                        .w_fill();
                                    label(ui, type_scale::SUB, p.text_tertiary, &row_badge)
                                        .w_fill();
                                });

                            render_endpoint_detail_and_copy(
                                ui,
                                p,
                                &spec,
                                full_url.as_deref(),
                                actions,
                            );
                        });
                });
            }
        });

        label(ui, type_scale::SUB, p.text_secondary, provider_context);
    });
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

    tonal_section(ui, p).p(16.0).gap(12.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().min_w(220.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, "参数不兼容时的处理")
                        .font_weight(weight(600));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "尽量兼容会自动忽略目标协议不支持的专属参数（如 cache_control、logprobs、seed）以保证正常回复；严格校验则直接返回 400 错误。",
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
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, "在响应头附带转换提示")
                        .font_weight(weight(500));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "发生参数忽略或降级时，在响应头附加 {} 方便排查（同时记录在请求记录中）。",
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

fn render_passthrough_block(
    ui: &mut Ui<'_>,
    p: &Palette,
    base_url: &str,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
    actions: &mut Vec<ProtocolAction>,
) {
    let passthrough_protos = passthrough_list_protocols(catalog, caps);
    if passthrough_protos.is_empty() {
        return;
    }
    ui.column().w_fill().gap(8.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Share,
            "向量、重排与媒体直转接口 · 按原协议直接转发（不参与对话协议互转）",
            |_| {},
        );

        tonal_section(ui, p).children(|ui| {
            for (idx, proto_id) in passthrough_protos.iter().enumerate() {
                let spec = protocol_spec(proto_id, catalog, caps);
                let full_url = build_gateway_endpoint_url(base_url, proto_id, catalog, caps);
                if idx > 0 {
                    hairline_h(ui, p);
                }
                ui.key(proto_id, |ui| {
                    ui.row()
                        .w_fill()
                        .px(14.0)
                        .py(10.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column()
                                .w(PROTOCOL_ENDPOINT_LEFT_COL_W)
                                .min_w(0.0)
                                .items_start()
                                .gap(2.0)
                                .children(|ui| {
                                    label(ui, type_scale::BODY, p.text_primary, &spec.label)
                                        .font_weight(weight(600))
                                        .w_fill();
                                    subtle_pill(ui, p, "按原协议直转");
                                });

                            render_endpoint_detail_and_copy(
                                ui,
                                p,
                                &spec,
                                full_url.as_deref(),
                                actions,
                            );
                        });
                });
            }
        });

        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "共用同一把 AI 调用密钥，支持多密钥轮换、故障自动切换与转发至远程服务器；同步 AI 编程工具时会自动过滤这类非对话模型。",
        );
    });
}

fn render_slot_block(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    state: &ProtocolEngineState,
    ext_plugins: &[InstalledPluginRow],
    actions: &mut Vec<ProtocolAction>,
) {
    ui.column().w_fill().gap(8.0).children(|ui| {
        section_heading(ui, p, IconName::Cpu, "核心协议转换引擎", |_| {});

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "接口协议转换为核心组件（同时仅启用一个）：安装并启用协议转换插件后即可按不同客户端协议自动互转；未启用时仅支持同协议直接转发。",
            );

            if ext_plugins.is_empty() {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(10.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            "当前未安装接口协议转换插件（同协议直连转发）",
                        )
                        .font_weight(weight(500));
                        if ui
                            .button("前往插件市场安装")
                            .outline()
                            .clicked()
                        {
                            actions.push(ProtocolAction::OpenPlugins(
                                PluginSection::Marketplace,
                                PluginCategory::Core,
                            ));
                        }
                    });
            } else {
                for plugin in ext_plugins {
                    let is_active = matches!(
                        state,
                        ProtocolEngineState::PluginActive { plugin_id, .. }
                            if plugin_id == &plugin.id
                    );
                    let display_name = if plugin.name.trim().is_empty() {
                        plugin.id.as_str()
                    } else {
                        plugin.name.as_str()
                    };
                    hairline_h(ui, p);
                    ui.key(&plugin.id, |ui| {
                        ui.row()
                            .w_fill()
                            .pt(6.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .children(|ui| {
                                        render_plugin_icon(
                                            ui,
                                            live.plugin_icon_svg(&plugin.id),
                                            IconName::Replace,
                                            16.0,
                                            p.text_primary,
                                        );
                                        dot(ui, p, if is_active { Status::Ok } else { Status::Idle });
                                        label(ui, type_scale::BODY, p.text_primary, display_name)
                                            .font_weight(weight(500));
                                        mono_chip(ui, p, format!("v{}", plugin.version));
                                        status_pill(
                                            ui,
                                            p,
                                            if is_active { Status::Ok } else { Status::Idle },
                                            if is_active { "当前启用" } else { "未启用" },
                                        );
                                    });
                                if is_active {
                                    if ui.button("停用").outline().clicked() {
                                        actions.push(ProtocolAction::DisablePlugin(
                                            plugin.id.clone(),
                                        ));
                                    }
                                } else if ui.button("切换启用").primary().clicked() {
                                    actions
                                        .push(ProtocolAction::EnablePlugin(plugin.id.clone()));
                                }
                            });
                    });
                }

                ui.row().w_fill().justify_end().children(|ui| {
                    if ui
                        .button("在插件管理中查看核心组件")
                        .ghost()
                        .clicked()
                    {
                        actions.push(ProtocolAction::OpenPlugins(
                            PluginSection::Installed,
                            PluginCategory::Core,
                        ));
                    }
                });
            }
        });
    });
}
