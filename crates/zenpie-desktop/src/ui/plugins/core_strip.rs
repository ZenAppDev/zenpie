//! 「核心组件」分类顶部的 4 卡片核心组件状态栏（`MCP 服务` / `技能库` / `路由引擎` / `接口格式兼容`，CPUI 即时模式）。

use cpui::Ui;
use cpui_icons::IconName;

use super::plugin_icon_tile;
use super::search::record_debug_bounds;
use crate::pages::Status;
use crate::plugins::{ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, label, section_heading, status_pill, tonal_section};

const CORE_SLOT_CARDS: [(&str, &str, &str); 4] = [
    ("mcp", "MCP 服务", "连接远程工具与内置网页搜索"),
    ("skills", "技能库", "管理与同步可复用的 SKILL.md 指令"),
    ("router", "路由引擎", "多供应商备用路线与智能选路"),
    ("protocol", "接口格式兼容", "4 种主流对话接口格式自动互转"),
];

struct CoreCardSpec<'a> {
    slot_key: &'static str,
    slot_title: &'static str,
    slot_hint: &'static str,
    slot_row: &'a ExclusiveSlotRow,
    active_plugin: Option<&'a InstalledPluginRow>,
    first_candidate: Option<&'a InstalledPluginRow>,
}

enum CoreCardAction {
    Inspect {
        plugin_id: String,
        should_load_ui: bool,
    },
    EnableExclusive {
        plugin_id: String,
        slot: String,
        host: PluginHost,
    },
    OpenMarketplaceCore,
}

fn synthesize_exclusive_slot(local: &LocalPluginsSnapshot, slot: &str) -> ExclusiveSlotRow {
    if let Some(found) = local.exclusive_slots.iter().find(|s| s.slot == slot) {
        return found.clone();
    }
    let host = if slot == "skills" {
        PluginHost::Local
    } else {
        PluginHost::Gateway
    };
    let candidates: Vec<String> = local
        .installed
        .iter()
        .filter(|p| p.slots.iter().any(|s| s == slot))
        .map(|p| p.id.clone())
        .collect();
    let active_id = local
        .installed
        .iter()
        .find(|p| p.active && p.slots.iter().any(|s| s == slot))
        .map(|p| p.id.clone());
    ExclusiveSlotRow {
        slot: slot.to_string(),
        host,
        active_id,
        candidates,
    }
}

impl ShellView {
    pub(super) fn render_core_status_strip(
        &mut self,
        ui: &mut Ui<'_>,
        local: &LocalPluginsSnapshot,
    ) {
        let p = *self.palette();
        let mut action: Option<CoreCardAction> = None;

        ui.column().w_fill().gap(8.0).children(|ui| {
            section_heading(
                ui,
                &p,
                IconName::Cpu,
                "核心组件状态栏（同类型同时启用一个）",
                |_| {},
            );

            let (_, strip_resp) = ui.flow().w_fill().gap(12.0).children_with_response(|ui| {
                for (slot_key, slot_title, slot_hint) in CORE_SLOT_CARDS {
                    let slot_row = synthesize_exclusive_slot(local, slot_key);
                    let active_plugin = slot_row
                        .active_id
                        .as_deref()
                        .and_then(|id| local.installed.iter().find(|r| r.id == id));
                    let first_candidate = slot_row
                        .candidates
                        .first()
                        .and_then(|id| local.installed.iter().find(|r| &r.id == id));

                    if let Some(act) = self.render_single_core_card(
                        ui,
                        &p,
                        CoreCardSpec {
                            slot_key,
                            slot_title,
                            slot_hint,
                            slot_row: &slot_row,
                            active_plugin,
                            first_candidate,
                        },
                    ) {
                        action = Some(act);
                    }
                }
            });
            record_debug_bounds(self, "plugins-core-status-strip", strip_resp.rect());
        });

        match action {
            Some(CoreCardAction::Inspect {
                plugin_id,
                should_load_ui,
            }) => {
                self.open_plugin_inspector(plugin_id.clone());
                if should_load_ui && let Some(live) = &self.live {
                    let _ = live.tx.send(Command::LoadPluginUi(plugin_id));
                }
            }
            Some(CoreCardAction::EnableExclusive {
                plugin_id,
                slot,
                host,
            }) => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SwitchExclusive {
                        id: plugin_id,
                        slot,
                        host,
                    });
                }
            }
            Some(CoreCardAction::OpenMarketplaceCore) => {
                self.clear_plugin_inspector();
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
            }
            None => {}
        }
    }

    fn render_single_core_card(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        spec: CoreCardSpec<'_>,
    ) -> Option<CoreCardAction> {
        let CoreCardSpec {
            slot_key,
            slot_title,
            slot_hint,
            slot_row,
            active_plugin,
            first_candidate,
        } = spec;
        let slot_vec = vec![slot_key.to_string()];
        let mut action = None;

        let (_, card_resp) = ui.key(format!("core-slot-card-{slot_key}"), |ui| {
            tonal_section(ui, p)
                .w(240.0)
                .min_w(220.0)
                .p(14.0)
                .gap(10.0)
                .border(1.0, c(p.hairline))
                .children_with_response(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                plugin_icon_tile(ui, p, &slot_vec, active_plugin.is_some());
                                label(ui, type_scale::GROUP, p.text_primary, slot_title);
                            });
                            if active_plugin.is_some() {
                                status_pill(ui, p, Status::Ok, "运行中");
                            } else if first_candidate.is_some() {
                                status_pill(ui, p, Status::Idle, "已安装 · 未启用");
                            } else {
                                status_pill(ui, p, Status::Warn, "未安装");
                            }
                        });

                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            if let Some(active) = active_plugin {
                                let name = if active.name.trim().is_empty() {
                                    active.id.as_str()
                                } else {
                                    active.name.as_str()
                                };
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("{name} · v{}", active.version),
                                )
                                .w_fill()
                                .truncate();
                                if ui.button("设置与详情").outline().small().clicked() {
                                    let pid = active.id.clone();
                                    let should_load_ui = self.live.as_ref().is_some_and(|l| {
                                        !l.plugin_ui_cache.contains_key(&pid)
                                            && !l.plugin_ui_loading.contains(&pid)
                                    });
                                    action = Some(CoreCardAction::Inspect {
                                        plugin_id: pid,
                                        should_load_ui,
                                    });
                                }
                            } else if let Some(cand) = first_candidate {
                                let name = if cand.name.trim().is_empty() {
                                    cand.id.as_str()
                                } else {
                                    cand.name.as_str()
                                };
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("{name} · v{}", cand.version),
                                )
                                .w_fill()
                                .truncate();
                                if ui.button("立即启用").primary().small().clicked() {
                                    action = Some(CoreCardAction::EnableExclusive {
                                        plugin_id: cand.id.clone(),
                                        slot: slot_key.to_string(),
                                        host: slot_row.host,
                                    });
                                }
                            } else {
                                label(ui, type_scale::SUB, p.text_secondary, slot_hint)
                                    .w_fill()
                                    .truncate();
                                if ui.button("去市场安装").primary().small().clicked() {
                                    action = Some(CoreCardAction::OpenMarketplaceCore);
                                }
                            }
                        });
                })
        });
        record_debug_bounds(self, format!("core-slot-card-{slot_key}"), card_resp.rect());
        action
    }
}
