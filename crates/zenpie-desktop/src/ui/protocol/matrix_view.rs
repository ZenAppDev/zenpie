//! Master-Detail 2-pane interface protocol compatibility workspace (`协议兼容` tab on
//! `PageId::Routing`), plus compact `4×4` matrix card reused by `ui/settings/gateway.rs`:
//! - Left `248px` master rail: chat protocol endpoints + non-chat passthrough endpoints + base URL
//! - Right detail workspace: full endpoint URL & auth quick links, `1×N` target provider mapping
//!   chips, protocol-synced curl/Python snippets, and compact compatibility policy strip
//! - Floating drawer (`查看完整 4×4 矩阵`): telemetry strip, centered `4×4` matrix, and core
//!   protocol plugin slot management.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode};

use super::detail_view::{
    ChatDetailArgs, render_chat_protocol_detail, render_passthrough_detail,
    render_protocol_empty_detail,
};
use super::snippets::render_inline_4x4_matrix;
use super::{
    ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel, format_capability_summary,
    installed_protocol_plugins, normalize_gateway_base_url, normalize_protocol_id, protocol_spec,
    resolve_engine_state, summarize_configured_provider_protocols,
};
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, drawer_header_bar, floating_page_drawer_sized, hairline_h, hairline_v, label,
    metric_text, mono_chip, mono_text, pointer_on_hover, scroll_column, section_heading,
    state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::models::RoutingSection;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::render_plugin_icon;

/// Fixed width of the `协议兼容` left master rail.
pub(in crate::ui) const PROTOCOL_RAIL_W: f32 = 248.0;
/// Strict left-aligned label column width retained for alignment contract tests.
#[cfg(test)]
pub(in crate::ui) const PROTOCOL_ENDPOINT_LEFT_COL_W: f32 = 204.0;
/// Fixed right-aligned copy button column width retained for alignment contract tests.
#[cfg(test)]
pub(in crate::ui) const PROTOCOL_ENDPOINT_COPY_COL_W: f32 = 118.0;

/// Window-scoped UI state for the Master-Detail `协议兼容` workspace.
#[derive(Debug, Default)]
pub(in crate::ui) struct ProtocolWorkspaceState {
    pub(in crate::ui) selected_protocol: Option<String>,
    pub(in crate::ui) matrix_drawer_open: bool,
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
            .map(normalize_protocol_id)
            .collect();
        let items: Vec<String> = caps
            .protocols
            .iter()
            .map(|p| normalize_protocol_id(p))
            .filter(|p| !p.is_empty() && !pair_set.contains(p))
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    Vec::new()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedProtocolKind {
    Chat(String),
    Passthrough(String),
    Empty,
}

fn resolve_selected_protocol(
    saved: Option<&str>,
    chat_protos: &[String],
    passthrough_protos: &[String],
) -> SelectedProtocolKind {
    if let Some(want) = saved {
        if let Some(p) = chat_protos.iter().find(|id| id.as_str() == want) {
            return SelectedProtocolKind::Chat(p.clone());
        }
        if let Some(p) = passthrough_protos.iter().find(|id| id.as_str() == want) {
            return SelectedProtocolKind::Passthrough(p.clone());
        }
    }
    if let Some(first) = chat_protos.first() {
        return SelectedProtocolKind::Chat(first.clone());
    }
    if let Some(first) = passthrough_protos.first() {
        return SelectedProtocolKind::Passthrough(first.clone());
    }
    SelectedProtocolKind::Empty
}

pub(super) enum ProtocolAction {
    SelectProtocol(String),
    OpenMatrixDrawer,
    CloseMatrixDrawer,
    EnablePlugin(String),
    DisablePlugin(String),
    OpenPlugins(PluginSection, PluginCategory),
    Goto(PageId),
    SaveProtocol(ProtocolConfig),
    CopyNotice(String),
}

impl ShellView {
    /// Jump directly to the `协议兼容` tab on `PageId::Routing`.
    pub fn open_protocol_details(&mut self) {
        self.models_ui.routing_section = RoutingSection::Protocol;
        self.goto(PageId::Routing);
    }

    /// Full Master-Detail `协议兼容` workspace rendered inside `PageId::Routing`.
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
        let provider_context = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &matrix.protocols,
            catalog,
            caps,
        );
        let chat_protos = endpoint_list_protocols(&matrix, catalog);
        let passthrough_protos = passthrough_list_protocols(catalog, caps);
        let selected = resolve_selected_protocol(
            self.models_ui.protocol_ui.selected_protocol.as_deref(),
            &chat_protos,
            &passthrough_protos,
        );
        let drawer_open = self.models_ui.protocol_ui.matrix_drawer_open;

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

        ui.column()
            .fill()
            .min_w(0.0)
            .bg(c(p.canvas))
            .overflow_hidden()
            .children(|ui| {
                ui.row().fill().min_w(0.0).overflow_hidden().children(|ui| {
                    // Left master rail (chat protocols + passthrough endpoints)
                    render_protocol_left_rail(
                        ui,
                        &p,
                        ProtocolRailArgs {
                            base_url: &base_url,
                            state: &state,
                            chat_protos: &chat_protos,
                            passthrough_protos: &passthrough_protos,
                            selected: &selected,
                            catalog,
                            caps,
                        },
                        &mut actions,
                    );

                    // Right detail workspace
                    ui.column()
                        .fill()
                        .min_w(0.0)
                        .overflow_hidden()
                        .children(|ui| {
                            scroll_column(ui).children(|ui| {
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .px(24.0)
                                    .py(18.0)
                                    .gap(16.0)
                                    .children(|ui| match &selected {
                                        SelectedProtocolKind::Chat(proto_id) => {
                                            render_chat_protocol_detail(
                                                ui,
                                                &p,
                                                ChatDetailArgs {
                                                    proto_id,
                                                    base_url: &base_url,
                                                    cfg: &cfg,
                                                    state: &state,
                                                    matrix: &matrix,
                                                    catalog,
                                                    caps,
                                                    snippets,
                                                    provider_context: &provider_context,
                                                },
                                                &mut actions,
                                            );
                                        }
                                        SelectedProtocolKind::Passthrough(proto_id) => {
                                            render_passthrough_detail(
                                                ui,
                                                &p,
                                                proto_id,
                                                &base_url,
                                                catalog,
                                                caps,
                                                &mut actions,
                                            );
                                        }
                                        SelectedProtocolKind::Empty => {
                                            render_protocol_empty_detail(
                                                ui,
                                                &p,
                                                &base_url,
                                                &state,
                                                &mut actions,
                                            );
                                        }
                                    });
                            });
                        });
                });

                // Floating drawer for full 4×4 matrix, telemetry stats, and core engine slot
                if drawer_open {
                    let out = floating_page_drawer_sized(ui, &p, 680.0, 0.0, 1.0, |ui| {
                        if drawer_header_bar(
                            ui,
                            &p,
                            "完整 4×4 协议兼容矩阵与引擎",
                            Some(&cap_summary),
                        )
                        .clicked()
                        {
                            actions.push(ProtocolAction::CloseMatrixDrawer);
                        }
                        scroll_column(ui).children(|ui| {
                            ui.column()
                                .w_fill()
                                .px(20.0)
                                .py(16.0)
                                .gap(16.0)
                                .children(|ui| {
                                    render_telemetry_card(
                                        ui,
                                        &p,
                                        &state,
                                        &cfg,
                                        &matrix,
                                        (
                                            translations_ok,
                                            translations_failed,
                                            active_streams,
                                            max_instances,
                                            generation,
                                        ),
                                    );
                                    render_inline_4x4_matrix(
                                        ui, &p, &state, &matrix, catalog, caps,
                                    );
                                    render_slot_block(
                                        ui,
                                        &p,
                                        live,
                                        &state,
                                        &ext_plugins,
                                        &mut actions,
                                    );
                                });
                        });
                    });
                    if out.outside_clicked {
                        actions.push(ProtocolAction::CloseMatrixDrawer);
                    }
                }
            });

        for action in actions {
            match action {
                ProtocolAction::SelectProtocol(id) => {
                    self.models_ui.protocol_ui.selected_protocol = Some(id);
                }
                ProtocolAction::OpenMatrixDrawer => {
                    self.models_ui.protocol_ui.matrix_drawer_open = true;
                }
                ProtocolAction::CloseMatrixDrawer => {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                }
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

struct ProtocolRailArgs<'a> {
    base_url: &'a str,
    state: &'a ProtocolEngineState,
    chat_protos: &'a [String],
    passthrough_protos: &'a [String],
    selected: &'a SelectedProtocolKind,
    catalog: Option<&'a ProtocolCatalogMeta>,
    caps: Option<&'a ProtocolCapabilities>,
}

fn render_protocol_left_rail(
    ui: &mut Ui<'_>,
    p: &Palette,
    args: ProtocolRailArgs<'_>,
    actions: &mut Vec<ProtocolAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    let rail_w = PROTOCOL_RAIL_W;

    ui.row().w(rail_w + 1.0).h_fill().children(|ui| {
        ui.column()
            .w(rail_w)
            .h_fill()
            .bg(c(p.surface_container))
            .children(|ui| {
                if let ProtocolEngineState::ExternalDisabled { installed_ids } = args.state {
                    ui.column()
                        .w_fill()
                        .p(10.0)
                        .gap(6.0)
                        .bg(c(p.warn_soft))
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_primary,
                                "协议转换组件已停用，当前仅支持同协议直转。",
                            );
                            if let Some(pid) = installed_ids.first()
                                && ui.button("立即启用组件").primary().clicked()
                            {
                                actions.push(ProtocolAction::EnablePlugin(pid.clone()));
                            }
                        });
                    hairline_h(ui, p);
                }

                scroll_column(ui).px(8.0).py(8.0).gap(4.0).children(|ui| {
                    ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!("对话协议端点（{}）", args.chat_protos.len()),
                        )
                        .font_weight(weight(600));
                    });

                    for proto_id in args.chat_protos {
                        let spec = protocol_spec(proto_id, args.catalog, args.caps);
                        let is_sel = matches!(args.selected, SelectedProtocolKind::Chat(s) if s == proto_id);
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
                                                if args.state.is_active() {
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
                                actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
                            }
                        });
                    }

                    if !args.passthrough_protos.is_empty() {
                        ui.column()
                            .w_fill()
                            .py(4.0)
                            .children(|ui| hairline_h(ui, p));
                        ui.row().w_fill().px(8.0).py(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!("非对话直转接口（{}）", args.passthrough_protos.len()),
                            )
                            .font_weight(weight(600));
                        });

                        for proto_id in args.passthrough_protos {
                            let spec = protocol_spec(proto_id, args.catalog, args.caps);
                            let is_sel = matches!(args.selected, SelectedProtocolKind::Passthrough(s) if s == proto_id);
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
                                                    .font_weight(weight(if is_sel {
                                                        600
                                                    } else {
                                                        500
                                                    }))
                                                    .truncate();
                                                subtle_pill(ui, p, "直转");
                                            });
                                        mono_text(ui, sub_fg, &spec.method_path).truncate();
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    actions.push(ProtocolAction::SelectProtocol(proto_id.clone()));
                                }
                            });
                        }
                    }
                });

                hairline_h(ui, p);
                ui.column().w_fill().p(10.0).gap(6.0).children(|ui| {
                    if ui
                        .button("复制接口根地址")
                        .icon(IconName::Copy)
                        .outline()
                        .w_fill()
                        .clicked()
                    {
                        ui.copy_text(args.base_url);
                        actions.push(ProtocolAction::CopyNotice("已复制 AI 接口根地址".into()));
                    }
                });
            });
        hairline_v(ui, p);
    });
}

fn render_telemetry_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    cfg: &ProtocolConfig,
    matrix: &ProtocolMatrixModel,
    metrics: (u64, u64, usize, usize, Option<u64>),
) {
    let (translations_ok, translations_failed, active_streams, max_instances, generation) = metrics;
    tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(8.0).children(|ui| {
                    dot(ui, p, state.status());
                    label(ui, type_scale::BODY, p.text_primary, state.engine_title())
                        .font_weight(weight(600));
                    status_pill(ui, p, state.status(), state.pill_label());
                });
                if let Some(gen_num) = generation {
                    subtle_pill(ui, p, format!("配置版本 #{gen_num}"));
                }
            });
        hairline_h(ui, p);
        ui.row().w_fill().pt(2.0).children(|ui| {
            render_stat_cell(
                ui,
                p,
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
                p,
                true,
                "当前活跃流",
                &active_streams.to_string(),
                &format!("并发上限 {max_instances}"),
            );
            render_stat_cell(
                ui,
                p,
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
    });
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
        .px(12.0)
        .gap(2.0)
        .children(|ui| {
            label(ui, type_scale::CAPTION, p.text_secondary, title);
            metric_text(ui, p.text_primary, value);
            label(ui, type_scale::CAPTION, p.text_tertiary, note);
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

        tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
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
                            type_scale::SUB,
                            p.text_primary,
                            "当前未安装外部协议转换插件",
                        )
                        .font_weight(weight(500));
                        if ui.button("前往插件市场安装").outline().clicked() {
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
                                        dot(
                                            ui,
                                            p,
                                            if is_active { Status::Ok } else { Status::Idle },
                                        );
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
