use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::PluginUpdateStatus;

use super::modals::InstallPreviewSpec;
use super::search::with_plugins_ui_mut;
use super::{
    friendly_plugin_status, installed_matches_search, is_plugin_quarantined_or_rejected,
    plugin_icon_tile,
};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, empty_state_card, hairline_h, info_pill, label, mono_chip, pointer_on_hover,
    section_heading, state_layer_hover, status_pill, subtle_pill, surface_card, weight,
};
use crate::ui::motion::mount_gated_skeleton_cards;
use desktop_model::pages::Status;
use desktop_model::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, PluginHost, PluginUpdateDiagnostic,
    RemoteCatalogSnapshot, resolve_installed_description,
};
use desktop_model::session::Command;
use desktop_model::shell::{PageId, PluginCategory, PluginSection, SettingsSection};
use desktop_model::tokens::{size, type_scale};

pub(super) fn should_report_source_unavailable(
    remote_catalog: Option<&RemoteCatalogSnapshot>,
    catalog_syncing: bool,
) -> bool {
    remote_catalog.is_some() && !catalog_syncing
}

type UpdateHint = (Option<(Status, String)>, Option<(Status, String)>);

fn resolve_update_presentation(
    row: &InstalledPluginRow,
    diag: Option<&PluginUpdateDiagnostic>,
    remote: Option<&RemoteCatalogSnapshot>,
    syncing: bool,
) -> UpdateHint {
    let broken = is_plugin_quarantined_or_rejected(&row.state_label);
    let warn = |b: String, h: String| (Some((Status::Warn, b)), Some((Status::Warn, h)));
    match &row.update {
        Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !row.pinned && broken => warn(
            format!("可升级 v{latest}"),
            format!("当前版本异常停用，建议更新至 v{latest} 恢复运行"),
        ),
        Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => warn(
            format!("v{latest} 需升级客户端"),
            format!("新版 v{latest} 不兼容：{reason}"),
        ),
        Some(PluginUpdateStatus::LocalOnly { .. })
            if diag
                .and_then(|d| d.switchable_source_id.as_deref())
                .is_some() =>
        {
            warn(
                "本地来源".into(),
                "当前以单仓库或本地方式安装，可一键切换到官方插件来源接收更新".into(),
            )
        }
        Some(PluginUpdateStatus::LocalOnly { .. }) => (Some((Status::Idle, "仅本地".into())), None),
        Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
            if let Some(rep_id) = diag.and_then(|d| d.replacement_id.as_deref()) {
                let name = diag
                    .and_then(|d| d.replacement_name.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(rep_id);
                warn(
                    format!("已更名为 {rep_id}"),
                    format!("该插件已由「{name}」替代，可一键安装新插件"),
                )
            } else if should_report_source_unavailable(remote, syncing) {
                warn("来源不可用".into(), reason.clone())
            } else {
                (None, None)
            }
        }
        Some(PluginUpdateStatus::Rejected { reason, .. }) => (
            Some((Status::Error, "更新被拒".into())),
            Some((Status::Error, reason.clone())),
        ),
        _ => (None, None),
    }
}

enum InstalledRowAction {
    Confirm {
        id: String,
        host: PluginHost,
        sha256: String,
    },
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    SwitchRegistrySource {
        id: String,
        host: PluginHost,
    },
    InstallReplacement {
        id: String,
        display_name: String,
        source: Option<String>,
        host: PluginHost,
    },
    UpgradeApp,
    Inspect {
        id: String,
    },
    ToggleEnabled {
        id: String,
        host: PluginHost,
        exclusive_slot: Option<String>,
        enabled: bool,
    },
}

impl ShellView {
    pub(super) fn render_installed_update_banner(&mut self, ui: &mut Ui<'_>) {
        let (count, updating) = self.live.as_ref().map_or((0, false), |l| {
            (
                l.local_plugins.as_ref().map_or(0, |lp| lp.update_count),
                l.batch_updating_plugins,
            )
        });
        if count == 0 {
            return;
        }
        let p = *self.palette();
        let mut apply_safe = false;
        let msg = format!(
            "发现 {count} 个插件可更新：无需新增权限的更新可一键完成；涉及新增权限或本地原生插件时会弹出确认框。"
        );
        ui.row()
            .w_fill()
            .px(14.0)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.info_soft))
            .border(1.0, c_alpha(p.info, 0.28))
            .items_center()
            .justify_between()
            .gap(12.0)
            .show(|ui| {
                ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                    ui.icon(IconName::Info).size(15.0).text_color(c(p.info));
                    label(ui, type_scale::SUB, p.text_primary, &msg).w_fill();
                });
                if updating {
                    ui.row().items_center().gap(6.0).px(8.0).py(4.0).show(|ui| {
                        ui.spinner().size(13.0);
                        label(ui, type_scale::SUB, p.text_secondary, "正在更新…")
                            .font_weight(weight(500));
                    });
                } else {
                    let hover_bg = state_layer_hover(&p, false);
                    let (_, resp) = ui
                        .row()
                        .items_center()
                        .px(8.0)
                        .py(4.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .hover(|s| s.bg(hover_bg))
                        .show_with_response(|ui| {
                            label(ui, type_scale::SUB, p.accent_text(), "一键更新插件")
                                .font_weight(weight(500));
                        });
                    pointer_on_hover(ui, &resp);
                    apply_safe = resp.clicked();
                }
            });
        if apply_safe && let Some(live) = &mut self.live {
            if live.tx.send(Command::ApplySafePluginUpdates).is_ok() {
                live.batch_updating_plugins = true;
            }
            live.message = Some("正在检查并更新无需新权限的插件…".into());
        }
    }

    pub(super) fn render_installed_section(
        &mut self,
        ui: &mut Ui<'_>,
        category: PluginCategory,
        query: &str,
        inspected_id: Option<&str>,
    ) {
        let p = *self.palette();
        let local_opt = self.live.as_ref().and_then(|l| l.local_plugins.as_ref());
        let remote_opt = self.live.as_ref().and_then(|l| l.remote_catalog.as_ref());
        let syncing = self.live.as_ref().is_some_and(|l| l.catalog_syncing);
        let Some(local) = local_opt else {
            ui.column().w_fill().gap(14.0).show(|ui| {
                mount_gated_skeleton_cards(ui, &p, 4, 340.0, true, true);
                empty_state_card(
                    ui,
                    &p,
                    IconName::Modules,
                    "正在读取已安装的插件…",
                    "正在从本地服务与本机环境收集已安装插件列表。",
                    |_| {},
                );
            });
            return;
        };
        let rows: Vec<&InstalledPluginRow> = local
            .installed
            .iter()
            .filter(|r| {
                let d = resolve_installed_description(&r.id, Some(local), remote_opt);
                category.matches_plugin(&r.id, &r.slots) && installed_matches_search(r, d, query)
            })
            .collect();
        let (mut action, mut clear_query, mut jump_cat) = (None, false, None);

        if rows.is_empty() {
            let (icon, title, desc, cta, is_clear) = if !query.trim().is_empty() {
                (
                    IconName::Search,
                    "未找到匹配的已安装插件",
                    format!("当前没有匹配「{}」的已安装插件。", query.trim()),
                    "清空搜索".into(),
                    true,
                )
            } else if category == PluginCategory::Tools {
                (
                    IconName::Wrench,
                    "暂无已安装的实用工具",
                    "实用工具用于清理、迁移与维护扩展，与 MCPs 无关。".into(),
                    "去插件市场浏览「实用工具」".into(),
                    false,
                )
            } else if local.installed.is_empty() {
                (
                    IconName::Modules,
                    "尚未安装任何插件",
                    "前往插件市场一键安装核心组件、模型供应商或 AI 工具插件。".into(),
                    "去插件市场浏览".into(),
                    false,
                )
            } else {
                (
                    IconName::Modules,
                    "该分类下暂无已安装插件",
                    format!("当前尚未安装「{}」分类插件。", category.label()),
                    format!("去插件市场浏览「{}」", category.label()),
                    false,
                )
            };
            empty_state_card(ui, &p, icon, title, desc, |ui| {
                let btn = ui.button(&cta);
                if (if is_clear {
                    btn.outline()
                } else {
                    btn.primary()
                })
                .clicked()
                {
                    if is_clear {
                        clear_query = true;
                    } else {
                        jump_cat = Some(category);
                    }
                }
            });
        } else {
            let heading = if category == PluginCategory::All && query.trim().is_empty() {
                format!("全部已安装插件（{}）", rows.len())
            } else {
                format!("{}（{}）", category.label(), rows.len())
            };
            ui.column().w_fill().gap(8.0).show(|ui| {
                section_heading(ui, &p, IconName::Modules, heading, |_| {});
                surface_card(ui, &p).clip_rounded_fit().show(|ui| {
                    for (idx, row) in rows.iter().enumerate() {
                        if idx > 0 {
                            hairline_h(ui, &p);
                        }
                        let sel = inspected_id == Some(row.id.as_str());
                        if let Some(a) =
                            self.render_row(ui, idx, (local, remote_opt, syncing), row, sel)
                        {
                            action = Some(a);
                        }
                    }
                });
            });
        }
        if clear_query {
            with_plugins_ui_mut(self, |st| st.installed_query.clear());
        }
        if let Some(cat) = jump_cat {
            self.clear_plugin_inspector();
            self.open_plugins(PluginSection::Marketplace, cat);
        }
        if let Some(act) = action {
            self.apply_row_action(act);
        }
    }

    fn render_row(
        &self,
        ui: &mut Ui<'_>,
        idx: usize,
        snap: (&LocalPluginsSnapshot, Option<&RemoteCatalogSnapshot>, bool),
        row: &InstalledPluginRow,
        selected: bool,
    ) -> Option<InstalledRowAction> {
        let (local, remote, syncing) = snap;
        let p = *self.palette();
        let host = row.host;
        let pending = !row.pending_reasons.is_empty();
        let broken = is_plugin_quarantined_or_rejected(&row.state_label);
        let quarantined = row.state_label.contains("异常停用") || row.state_label.contains("隔离");
        let excl_slot = row
            .slots
            .iter()
            .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
            .cloned();
        let core = excl_slot.is_some() || PluginCategory::Core.matches_plugin(&row.id, &row.slots);
        let diag = local.diagnostic(&row.id);
        let avail = match &row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !row.pinned => {
                Some(latest.as_str())
            }
            _ => None,
        };
        let (badge, hint) = resolve_update_presentation(row, diag, remote, syncing);
        let (st, status_text) = friendly_plugin_status(row);
        let name = if row.name.trim().is_empty() {
            &row.id
        } else {
            &row.name
        };
        let slot_label = PluginCategory::plugin_slot_label(&row.id, &row.slots);
        let ver_chip = avail.map_or_else(
            || format!("v{}", row.version),
            |l| format!("v{} → v{l}", row.version),
        );
        let desc = resolve_installed_description(&row.id, Some(local), remote);
        let desc_line = if desc.is_empty() {
            format!("{slot_label} · 来源：{}", row.source)
        } else {
            desc.into()
        };
        let updating = self
            .live
            .as_ref()
            .is_some_and(|l| l.is_plugin_updating(&row.id));
        let sel_bg = c_alpha(p.primary_container, if p.is_dark() { 0.55 } else { 0.62 });
        let (mut action, mut interacted) = (None, false);

        let (_, resp) = ui.key(format!("plugin-row-{idx}-{}", row.id), |ui| {
            ui.row()
                .w_fill()
                .px(16.0)
                .py(13.0)
                .gap(16.0)
                .items_center()
                .justify_between()
                .when(selected, |r| r.bg(sel_bg))
                .hover(|s| s.bg(state_layer_hover(&p, selected)))
                .show_with_response(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(12.0)
                        .show(|ui| {
                            let icon = local.resolve_icon_svg(&row.id, remote);
                            let cat_slot = [String::from("catalog")];
                            let slots = if slot_label == "模型目录" {
                                &cat_slot[..]
                            } else {
                                &row.slots[..]
                            };
                            plugin_icon_tile(ui, &p, icon, slots, row.active);
                            ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                                ui.flow().w_fill().items_center().gap(7.0).show(|ui| {
                                    let fg = if selected {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    };
                                    label(ui, type_scale::BODY, fg, name)
                                        .font_weight(weight(600))
                                        .truncate();
                                    mono_chip(ui, &p, &ver_chip);
                                    if core {
                                        info_pill(ui, &p, "核心组件");
                                    }
                                    subtle_pill(ui, &p, slot_label);
                                    if row.pinned {
                                        subtle_pill(ui, &p, "已锁定");
                                    }
                                    if avail.is_some()
                                        && (host == PluginHost::Local
                                            || !row.kind.eq_ignore_ascii_case("wasm"))
                                    {
                                        status_pill(ui, &p, Status::Warn, "需确认权限");
                                    }
                                    if let Some((bs, bt)) = &badge {
                                        status_pill(ui, &p, *bs, bt);
                                    }
                                });
                                let dfg = if selected {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                };
                                label(ui, type_scale::SUB, dfg, &desc_line).line_clamp(2);
                                if pending {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.warn,
                                        format!("待确认权限：{}", row.pending_reasons.join("；")),
                                    )
                                    .w_fill();
                                } else if let Some((hs, ht)) = &hint {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if *hs == Status::Error {
                                            p.error
                                        } else {
                                            p.warn
                                        },
                                        ht,
                                    )
                                    .w_fill();
                                }
                            });
                        });
                    ui.row().items_center().gap(8.0).show(|ui| {
                        if pending
                            && let Some(sha) = &row.sha256
                            && ui.button("确认权限").primary().clicked()
                        {
                            action = Some(InstalledRowAction::Confirm {
                                id: row.id.clone(),
                                host,
                                sha256: sha.clone(),
                            });
                        }
                        if let Some(latest) = avail {
                            let lbl = if updating {
                                "更新中…".into()
                            } else {
                                format!("更新 v{latest}")
                            };
                            let (hit, wr) = ui.row().items_center().show_with_response_ret(|ui| {
                                ui.button(lbl).primary().loading(updating).clicked()
                            });
                            interacted |= wr.clicked();
                            if hit {
                                action = Some(InstalledRowAction::PreviewUpdate {
                                    id: row.id.clone(),
                                    host,
                                });
                            }
                        } else if matches!(&row.update, Some(PluginUpdateStatus::LocalOnly { .. }))
                            && diag
                                .and_then(|d| d.switchable_source_id.as_deref())
                                .is_some()
                        {
                            if ui.button("切换官方源").outline().clicked() {
                                action = Some(InstalledRowAction::SwitchRegistrySource {
                                    id: row.id.clone(),
                                    host,
                                });
                            }
                        } else if matches!(
                            &row.update,
                            Some(PluginUpdateStatus::SourceUnavailable { .. })
                        ) && let Some(d) = diag
                            && let Some(rid) = &d.replacement_id
                        {
                            let rname = d
                                .replacement_name
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(rid);
                            if ui.button(format!("安装 {rname}")).primary().clicked() {
                                action = Some(InstalledRowAction::InstallReplacement {
                                    id: rid.clone(),
                                    display_name: rname.into(),
                                    source: d.replacement_source_id.clone(),
                                    host: if d.replacement_is_local {
                                        PluginHost::Local
                                    } else {
                                        PluginHost::Gateway
                                    },
                                });
                            }
                        } else if matches!(
                            &row.update,
                            Some(PluginUpdateStatus::UpdateIncompatible { .. })
                        ) && ui.button("升级客户端").outline().clicked()
                        {
                            action = Some(InstalledRowAction::UpgradeApp);
                        }
                        if quarantined && !pending && ui.button("重新启用").primary().clicked()
                        {
                            action = Some(InstalledRowAction::ToggleEnabled {
                                id: row.id.clone(),
                                host,
                                exclusive_slot: excl_slot.clone(),
                                enabled: true,
                            });
                        }
                        status_pill(ui, &p, st, status_text);
                        let (_, sr) = ui.row().items_center().show_with_response(|ui| {
                            let mut enabled = row.enabled;
                            if ui
                                .switch(&mut enabled, "")
                                .disabled(pending || broken || updating)
                                .changed()
                            {
                                action = Some(InstalledRowAction::ToggleEnabled {
                                    id: row.id.clone(),
                                    host,
                                    exclusive_slot: excl_slot.clone(),
                                    enabled,
                                });
                            }
                        });
                        interacted |= sr.clicked();
                    });
                })
        });
        pointer_on_hover(ui, &resp);
        if action.is_none() && !interacted && resp.clicked() {
            action = Some(InstalledRowAction::Inspect { id: row.id.clone() });
        }
        action
    }

    fn apply_row_action(&mut self, action: InstalledRowAction) {
        match action {
            InstalledRowAction::Confirm { id, host, sha256 } => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::ConfirmPlugin {
                        id,
                        host,
                        expected_sha256: sha256,
                    });
                }
            }
            InstalledRowAction::PreviewUpdate { id, host } => self.start_plugin_update(id, host),
            InstalledRowAction::SwitchRegistrySource { id, host } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SwitchPluginToRegistrySource {
                        id: id.clone(),
                        host,
                    });
                    live.message = Some(format!("正在将 {id} 切换至已订阅插件来源…"));
                }
            }
            InstalledRowAction::InstallReplacement {
                id,
                display_name,
                source,
                host,
            } => {
                let loading_message = Some(format!("正在加载替代插件 {id}…"));
                self.start_install_preview(InstallPreviewSpec {
                    id,
                    display_name,
                    description: None,
                    target_version: None,
                    source,
                    host,
                    loading_message,
                });
            }
            InstalledRowAction::UpgradeApp => self.goto(PageId::Settings(SettingsSection::About)),
            InstalledRowAction::Inspect { id } => self.open_plugin_inspector(id),
            InstalledRowAction::ToggleEnabled {
                id,
                host,
                exclusive_slot,
                enabled,
            } => {
                if let Some(live) = &self.live {
                    let cmd = match (enabled, exclusive_slot) {
                        (true, Some(slot)) => Command::SwitchExclusive { id, slot, host },
                        _ => Command::SetPluginEnabled { id, host, enabled },
                    };
                    let _ = live.tx.send(cmd);
                }
            }
        }
    }
}
