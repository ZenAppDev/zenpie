//! 「已安装」视图（CPUI 即时模式）：
//! - 顶部常规插件可更新提示横幅；
//! - `实用工具` 分类独立空状态说明（明确与 MCP 服务无关）；
//! - 富信息已安装行（图标磁贴、名称、版本、`核心组件` 标签、真实功能简介、行尾状态标签与启用开关，点击整行打开详情与设置抽屉）；
//! - 冷缓存未同步前不误报 `"来源订阅源不可用"` / `"来源不可用"`。

use cpui::{Rect, Ui};
use cpui_icons::IconName;
use zenpie_api::PluginUpdateStatus;

use super::modals::InstallPreviewSpec;
use super::search::{record_debug_bounds, with_plugins_ui_mut};
use super::{
    friendly_plugin_status, installed_matches_search, is_plugin_quarantined_or_rejected,
    plugin_icon_tile,
};
use crate::pages::Status;
use crate::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, PluginHost, PluginUpdateDiagnostic,
    RemoteCatalogSnapshot, resolve_installed_description,
};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, empty_state_card, hairline_h, info_pill, label, mono_chip, pointer_on_hover,
    section_heading, state_layer_hover, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::motion::mount_gated_skeleton_cards;

pub(super) const TOOLS_EMPTY_DESCRIPTION: &str =
    "实用工具用于清理、迁移与维护扩展，与 MCPs 无关。暂无已安装项，可在插件市场浏览。";

/// 判断当前是否已完成远端市场目录同步：冷缓存未同步前禁止误报 `"来源不可用"` / `"来源订阅源不可用"`。
pub(super) fn should_report_source_unavailable(
    remote_catalog: Option<&RemoteCatalogSnapshot>,
    catalog_syncing: bool,
) -> bool {
    remote_catalog.is_some() && !catalog_syncing
}

pub(super) type InstalledUpdatePresentation = (Option<(Status, String)>, Option<(Status, String)>);

/// 解析已安装行上的更新徽章与提示文案（冷缓存未同步前不误报来源不可用）。
pub(super) fn resolve_installed_update_presentation(
    row: &InstalledPluginRow,
    diagnostic: Option<&PluginUpdateDiagnostic>,
    remote_catalog: Option<&RemoteCatalogSnapshot>,
    catalog_syncing: bool,
) -> InstalledUpdatePresentation {
    let is_broken = is_plugin_quarantined_or_rejected(&row.state_label);
    match &row.update {
        Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !row.pinned && is_broken => (
            Some((Status::Warn, format!("可升级 v{latest}"))),
            Some((
                Status::Warn,
                format!("当前版本异常停用，建议更新至 v{latest} 恢复运行"),
            )),
        ),
        Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => (
            Some((Status::Warn, format!("v{latest} 需升级客户端"))),
            Some((Status::Warn, format!("新版 v{latest} 不兼容：{reason}"))),
        ),
        Some(PluginUpdateStatus::LocalOnly { .. }) => {
            if diagnostic
                .and_then(|d| d.switchable_source_id.as_deref())
                .is_some()
            {
                (
                    Some((Status::Warn, "本地来源".into())),
                    Some((
                        Status::Warn,
                        "当前以单仓库或本地方式安装，可一键切换到官方插件来源接收更新".into(),
                    )),
                )
            } else {
                (Some((Status::Idle, "仅本地".into())), None)
            }
        }
        Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
            if let Some(rep_id) = diagnostic.and_then(|d| d.replacement_id.as_deref()) {
                let rep_name = diagnostic
                    .and_then(|d| d.replacement_name.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(rep_id);
                (
                    Some((Status::Warn, format!("已更名为 {rep_id}"))),
                    Some((
                        Status::Warn,
                        format!("该插件已由「{rep_name}」替代，可一键安装新插件"),
                    )),
                )
            } else if should_report_source_unavailable(remote_catalog, catalog_syncing) {
                (
                    Some((Status::Warn, "来源不可用".into())),
                    Some((Status::Warn, reason.clone())),
                )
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

struct InstalledRowRenderCtx<'a> {
    idx: usize,
    local: &'a LocalPluginsSnapshot,
    remote_catalog: Option<&'a RemoteCatalogSnapshot>,
    catalog_syncing: bool,
    row: &'a InstalledPluginRow,
    selected: bool,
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
        let (update_count, batch_updating) = self.live.as_ref().map_or((0, false), |l| {
            let count = l.local_plugins.as_ref().map_or(0, |lp| lp.update_count);
            (count, l.batch_updating_plugins)
        });
        if update_count == 0 {
            return;
        }
        let p = *self.palette();
        let mut apply_safe = false;

        let (_, resp) = ui
            .row()
            .w_fill()
            .px(14.0)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.info_soft))
            .border(1.0, c_alpha(p.info, 0.28))
            .items_center()
            .justify_between()
            .gap(12.0)
            .children_with_response(|ui| {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    ui.icon(IconName::Info).size(15.0).text_color(c(p.info));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "发现 {update_count} 个插件可更新：无需新增权限的更新可一键完成；涉及新增权限或本地原生插件时会弹出确认框。"
                        ),
                    )
                    .w_fill();
                });
                if batch_updating {
                    let (_, loading_resp) = ui
                        .row()
                        .items_center()
                        .gap(6.0)
                        .px(8.0)
                        .py(4.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .children_with_response(|ui| {
                            ui.spinner().size(13.0);
                            label(ui, type_scale::SUB, p.text_secondary, "正在更新…")
                                .font_weight(weight(500));
                        });
                    record_debug_bounds(
                        self,
                        "plugins-installed-update-banner-action",
                        loading_resp.rect(),
                    );
                    record_debug_bounds(
                        self,
                        "plugins-installed-update-banner-loading",
                        loading_resp.rect(),
                    );
                } else {
                    let hover_bg = state_layer_hover(&p, false);
                    let (_, update_link_resp) = ui
                        .row()
                        .items_center()
                        .px(8.0)
                        .py(4.0)
                        .rounded(size::COMPACT_CONTROL_RADIUS)
                        .hover(|s| s.bg(hover_bg))
                        .children_with_response(|ui| {
                            label(ui, type_scale::SUB, p.accent_text(), "一键更新插件")
                                .font_weight(weight(500));
                        });
                    pointer_on_hover(ui, &update_link_resp);
                    record_debug_bounds(
                        self,
                        "plugins-installed-update-banner-action",
                        update_link_resp.rect(),
                    );
                    if update_link_resp.clicked() {
                        apply_safe = true;
                    }
                }
            });
        record_debug_bounds(self, "plugins-installed-update-banner", resp.rect());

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
        let local_opt = self.live.as_ref().and_then(|l| l.local_plugins.clone());
        let remote_opt = self.live.as_ref().and_then(|l| l.remote_catalog.clone());
        let catalog_syncing = self.live.as_ref().is_some_and(|l| l.catalog_syncing);

        let Some(local) = local_opt else {
            ui.column().w_fill().gap(14.0).children(|ui| {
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

        let mut row_action: Option<InstalledRowAction> = None;
        let mut clear_query = false;
        let mut jump_marketplace_cat: Option<PluginCategory> = None;

        let (_, sec_resp) = ui.column().w_fill().gap(16.0).children_with_response(|ui| {
            let rows: Vec<&InstalledPluginRow> = local
                .installed
                .iter()
                .filter(|r| {
                    let desc =
                        resolve_installed_description(&r.id, Some(&local), remote_opt.as_ref());
                    category.matches_plugin(&r.id, &r.slots)
                        && installed_matches_search(r, desc, query)
                })
                .collect();

            if rows.is_empty() {
                if !query.trim().is_empty() {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Search,
                        "未找到匹配的已安装插件",
                        format!(
                            "当前没有匹配「{}」的已安装插件，可清空搜索词或前往插件市场查找。",
                            query.trim()
                        ),
                        |ui| {
                            if ui.button("清空搜索").outline().clicked() {
                                clear_query = true;
                            }
                        },
                    );
                } else if category == PluginCategory::Tools {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Wrench,
                        "暂无已安装的实用工具",
                        TOOLS_EMPTY_DESCRIPTION,
                        |ui| {
                            if ui.button("去插件市场浏览「实用工具」").primary().clicked()
                            {
                                jump_marketplace_cat = Some(PluginCategory::Tools);
                            }
                        },
                    );
                } else {
                    let (title, desc, cta_label) = if local.installed.is_empty() {
                        (
                            "尚未安装任何插件",
                            "前往插件市场按需一键安装核心组件、模型供应商或 AI 工具插件。"
                                .to_string(),
                            "去插件市场浏览".to_string(),
                        )
                    } else {
                        (
                            "该分类下暂无已安装插件",
                            format!(
                                "当前尚未安装「{}」分类插件，可在插件市场按分类挑选并一键安装。",
                                category.label()
                            ),
                            format!("去插件市场浏览「{}」", category.label()),
                        )
                    };
                    empty_state_card(ui, &p, IconName::Modules, title, desc, |ui| {
                        if ui.button(&cta_label).primary().clicked() {
                            jump_marketplace_cat = Some(category);
                        }
                    });
                }
            } else {
                let heading = if category == PluginCategory::All && query.trim().is_empty() {
                    format!("全部已安装插件（{}）", rows.len())
                } else {
                    format!("{}（{}）", category.label(), rows.len())
                };
                ui.column().w_fill().gap(8.0).children(|ui| {
                    section_heading(ui, &p, IconName::Modules, heading, |_| {});
                    tonal_section(ui, &p)
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            for (idx, row) in rows.iter().enumerate() {
                                if idx > 0 {
                                    hairline_h(ui, &p);
                                }
                                let selected = inspected_id == Some(row.id.as_str());
                                if let Some(act) = self.render_installed_row(
                                    ui,
                                    InstalledRowRenderCtx {
                                        idx,
                                        local: &local,
                                        remote_catalog: remote_opt.as_ref(),
                                        catalog_syncing,
                                        row,
                                        selected,
                                    },
                                ) {
                                    row_action = Some(act);
                                }
                            }
                        });
                });
            }
        });
        record_debug_bounds(self, "plugins-installed-section", sec_resp.rect());

        if clear_query {
            with_plugins_ui_mut(self, |st| st.installed_query.clear());
        }
        if let Some(target_cat) = jump_marketplace_cat {
            self.clear_plugin_inspector();
            self.open_plugins(PluginSection::Marketplace, target_cat);
        }
        if let Some(act) = row_action {
            self.apply_installed_row_action(act);
        }
    }

    fn render_installed_row(
        &self,
        ui: &mut Ui<'_>,
        ctx: InstalledRowRenderCtx<'_>,
    ) -> Option<InstalledRowAction> {
        let InstalledRowRenderCtx {
            idx,
            local,
            remote_catalog,
            catalog_syncing,
            row,
            selected,
        } = ctx;
        let p = *self.palette();
        let host = row.host;
        let is_pending = !row.pending_reasons.is_empty();
        let is_broken = is_plugin_quarantined_or_rejected(&row.state_label);
        let is_quarantined =
            row.state_label.contains("异常停用") || row.state_label.contains("隔离");
        let excl_slot = row
            .slots
            .iter()
            .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
            .cloned();
        let is_core =
            excl_slot.is_some() || PluginCategory::Core.matches_plugin(&row.id, &row.slots);
        let diagnostic = local.diagnostic(&row.id);

        let avail_ver = match &row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !row.pinned => {
                Some(latest.clone())
            }
            _ => None,
        };
        let (update_badge, update_hint) =
            resolve_installed_update_presentation(row, diagnostic, remote_catalog, catalog_syncing);

        let (st, status_text) = friendly_plugin_status(row);
        let display_name = if row.name.trim().is_empty() {
            row.id.as_str()
        } else {
            row.name.as_str()
        };
        let slot_label = PluginCategory::plugin_slot_label(&row.id, &row.slots);
        let version_chip_text = match &avail_ver {
            Some(latest) => format!("v{} → v{latest}", row.version),
            None => format!("v{}", row.version),
        };
        let resolved_desc = resolve_installed_description(&row.id, Some(local), remote_catalog);
        let description_line = if resolved_desc.is_empty() {
            format!("{slot_label} · 来源：{}", row.source)
        } else {
            resolved_desc.to_string()
        };

        let is_updating = self
            .live
            .as_ref()
            .is_some_and(|l| l.is_plugin_updating(&row.id));
        let hover_bg = state_layer_hover(&p, selected);
        let selected_bg = c_alpha(p.primary_container, if p.is_dark() { 0.55 } else { 0.62 });
        let mut action = None;
        let mut control_interacted = false;
        let mut update_btn_rect: Option<Rect> = None;
        let mut update_loading_rect: Option<Rect> = None;
        let mut status_rect: Option<Rect> = None;
        let mut switch_rect: Option<Rect> = None;

        let (_, row_resp) = ui.key(format!("plugin-row-{idx}-{}", row.id), |ui| {
            ui.row()
                .w_fill()
                .px(16.0)
                .py(13.0)
                .gap(16.0)
                .items_center()
                .justify_between()
                .when(selected, |r| r.bg(selected_bg))
                .hover(|s| s.bg(hover_bg))
                .children_with_response(|ui| {
                    // Left: icon tile + metadata
                    ui.row().w_fill().items_start().gap(12.0).children(|ui| {
                        let icon_svg = local.resolve_icon_svg(&row.id, remote_catalog);
                        let catalog_icon_slot = [String::from("catalog")];
                        let icon_slots = if slot_label == "模型目录" {
                            catalog_icon_slot.as_slice()
                        } else {
                            row.slots.as_slice()
                        };
                        plugin_icon_tile(ui, &p, icon_svg, icon_slots, row.active);
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            ui.flow().w_fill().items_center().gap(7.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    if selected {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    },
                                    display_name,
                                )
                                .font_weight(weight(600))
                                .truncate();
                                mono_chip(ui, &p, &version_chip_text);
                                if is_core {
                                    info_pill(ui, &p, "核心组件");
                                }
                                subtle_pill(ui, &p, slot_label);
                                if row.pinned {
                                    subtle_pill(ui, &p, "已锁定");
                                }
                                if let Some((bst, btext)) = &update_badge {
                                    status_pill(ui, &p, *bst, btext);
                                }
                            });

                            label(
                                ui,
                                type_scale::SUB,
                                if selected {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                },
                                &description_line,
                            )
                            .line_clamp(2);

                            if is_pending {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.warn,
                                    format!("待确认权限：{}", row.pending_reasons.join("；")),
                                )
                                .w_fill();
                            } else if let Some((hst, htext)) = &update_hint {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    if *hst == Status::Error {
                                        p.error
                                    } else {
                                        p.warn
                                    },
                                    htext,
                                )
                                .w_fill();
                            }
                        });
                    });

                    // Right: contextual buttons + status pill + switch
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if is_pending
                            && let Some(sha) = &row.sha256
                            && ui.button("确认权限").primary().clicked()
                        {
                            action = Some(InstalledRowAction::Confirm {
                                id: row.id.clone(),
                                host,
                                sha256: sha.clone(),
                            });
                        }

                        if let Some(latest) = &avail_ver {
                            let btn_label = if is_updating {
                                "更新中…".to_string()
                            } else {
                                format!("更新 v{latest}")
                            };
                            let (clicked, wrap_resp) =
                                ui.row().items_center().children_with_response(|ui| {
                                    ui.button(btn_label)
                                        .primary()
                                        .loading(is_updating)
                                        .clicked()
                                });
                            update_btn_rect = Some(wrap_resp.rect());
                            if is_updating {
                                update_loading_rect = Some(wrap_resp.rect());
                            }
                            if wrap_resp.clicked() {
                                control_interacted = true;
                            }
                            if clicked {
                                action = Some(InstalledRowAction::PreviewUpdate {
                                    id: row.id.clone(),
                                    host,
                                });
                            }
                        } else if matches!(&row.update, Some(PluginUpdateStatus::LocalOnly { .. }))
                            && diagnostic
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
                        ) && let Some(diag) = diagnostic
                            && let Some(rep_id) = diag.replacement_id.as_ref()
                        {
                            let rep_name = diag
                                .replacement_name
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(rep_id.as_str());
                            let rep_host = if diag.replacement_is_local {
                                PluginHost::Local
                            } else {
                                PluginHost::Gateway
                            };
                            if ui.button(format!("安装 {rep_name}")).primary().clicked() {
                                action = Some(InstalledRowAction::InstallReplacement {
                                    id: rep_id.clone(),
                                    display_name: rep_name.to_string(),
                                    source: diag.replacement_source_id.clone(),
                                    host: rep_host,
                                });
                            }
                        } else if matches!(
                            &row.update,
                            Some(PluginUpdateStatus::UpdateIncompatible { .. })
                        ) && ui.button("升级客户端").outline().clicked()
                        {
                            action = Some(InstalledRowAction::UpgradeApp);
                        }

                        if is_quarantined
                            && !is_pending
                            && ui.button("重新启用").primary().clicked()
                        {
                            action = Some(InstalledRowAction::ToggleEnabled {
                                id: row.id.clone(),
                                host,
                                exclusive_slot: excl_slot.clone(),
                                enabled: true,
                            });
                        }

                        let (_, status_resp) =
                            ui.row().items_center().children_with_response(|ui| {
                                status_pill(ui, &p, st, status_text);
                            });
                        status_rect = Some(status_resp.rect());

                        let (_, switch_resp) =
                            ui.row().items_center().children_with_response(|ui| {
                                let mut enabled = row.enabled;
                                if ui
                                    .switch(&mut enabled, "")
                                    .disabled(is_pending || is_broken || is_updating)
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
                        switch_rect = Some(switch_resp.rect());
                        if switch_resp.clicked() {
                            control_interacted = true;
                        }
                    });
                })
        });
        pointer_on_hover(ui, &row_resp);
        if action.is_none() && !control_interacted && row_resp.clicked() {
            action = Some(InstalledRowAction::Inspect { id: row.id.clone() });
        }
        record_debug_bounds(
            self,
            format!("installed-plugin-row-{}", row.id),
            row_resp.rect(),
        );
        if let Some(rect) = update_btn_rect {
            record_debug_bounds(self, format!("installed-plugin-update-{}", row.id), rect);
        }
        if let Some(rect) = update_loading_rect {
            record_debug_bounds(
                self,
                format!("installed-plugin-update-loading-{}", row.id),
                rect,
            );
        }
        if let Some(rect) = status_rect {
            record_debug_bounds(self, format!("installed-plugin-status-{}", row.id), rect);
        }
        if let Some(rect) = switch_rect {
            record_debug_bounds(self, format!("installed-plugin-switch-{}", row.id), rect);
        }
        action
    }

    fn apply_installed_row_action(&mut self, action: InstalledRowAction) {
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
            InstalledRowAction::PreviewUpdate { id, host } => {
                self.start_plugin_update(id, host);
            }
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
                let loading_msg = format!("正在加载替代插件 {id}…");
                self.start_install_preview(InstallPreviewSpec {
                    id,
                    display_name,
                    description: None,
                    target_version: None,
                    source,
                    host,
                    loading_message: Some(loading_msg),
                });
            }
            InstalledRowAction::UpgradeApp => {
                self.goto(PageId::Settings(SettingsSection::About));
            }
            InstalledRowAction::Inspect { id } => {
                self.open_plugin_inspector(id);
            }
            InstalledRowAction::ToggleEnabled {
                id,
                host,
                exclusive_slot,
                enabled,
            } => {
                if let Some(live) = &self.live {
                    if enabled && let Some(slot_name) = exclusive_slot {
                        let _ = live.tx.send(Command::SwitchExclusive {
                            id,
                            slot: slot_name,
                            host,
                        });
                    } else {
                        let _ = live
                            .tx
                            .send(Command::SetPluginEnabled { id, host, enabled });
                    }
                }
            }
        }
    }
}
