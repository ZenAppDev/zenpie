use crate::ui::components::ContainerDynExt;
pub const PROTOCOL_ENDPOINT_COPY_COL_W: f32 = 118.0;
pub const PROTOCOL_ENDPOINT_LEFT_COL_W: f32 = 204.0;
use super::{ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel, normalize_protocol_id};
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    dot, hairline_h, label, mono_chip, section_heading, status_pill, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::render_plugin_icon;
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig};

#[derive(Debug, Default)]
pub struct ProtocolWorkspaceState {
    pub selected_protocol: Option<String>,
    pub matrix_drawer_open: bool,
}

pub fn endpoint_list_protocols(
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

pub fn passthrough_list_protocols(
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

pub enum ProtocolAction {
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

pub fn render_protocol_engine_drawer_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    state: &ProtocolEngineState,
    ext_plugins: &[InstalledPluginRow],
    actions: &mut Vec<ProtocolAction>,
) {
    render_slot_block(ui, p, live, state, ext_plugins, actions);
}

pub fn render_slot_block(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    state: &ProtocolEngineState,
    ext_plugins: &[InstalledPluginRow],
    actions: &mut Vec<ProtocolAction>,
) {
    ui.column().w_fill().gap(8.0).show(|ui| {
        section_heading(ui, p, IconName::Cpu, "核心协议转换引擎", |_| {});

        tonal_section(ui, p).p(14.0).gap(10.0).show(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "接口协议转换为核心组件（同时仅启用一个）：安装并启用协议转换插件后即可按不同客户端协议自动互转；未启用时仅支持同协议直接转发。",
            )
            .w_fill();

            if ext_plugins.is_empty() {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(10.0)
                    .show(|ui| {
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
                            .show(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .show(|ui| {
                                        render_plugin_icon(
                                            ui,
                                            live.plugin_icon_svg(&plugin.id),
                                            IconName::Replace,
                                            16.0,
                                            if is_active {
                                                p.accent_text()
                                            } else {
                                                p.text_secondary
                                            },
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

                ui.row().w_fill().justify_end().show(|ui| {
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

use crate::plugins::PluginHost;
use crate::session::Command;
use crate::ui::ShellView;

impl ShellView {
    pub(in crate::ui) fn apply_protocol_actions(&mut self, actions: Vec<ProtocolAction>) {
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
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
                    self.open_plugins(section, category);
                }
                ProtocolAction::Goto(page) => {
                    self.models_ui.protocol_ui.matrix_drawer_open = false;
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
