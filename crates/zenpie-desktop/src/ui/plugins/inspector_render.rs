//! `520px` 滑出式插件详情抽屉（`PluginInspectorState`）内部视图渲染（CPUI 即时模式）。

use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::{ActionSpec, DeclNode, FieldKind};

use super::decl_form::save_row;
use super::inspector::{
    INSPECTOR_SECTION_ORDER, InspectorSection, NativeSettingsPage, PluginInspectorState,
    SAVE_BLOCKED_NOT_LOADED, native_settings_page,
};
use super::search::record_debug_bounds;
use super::{friendly_plugin_status, plugin_icon_tile, plugin_inspector_scroll_id};
use crate::pages::Status;
use crate::plugins::{PluginHost, RemoveConfirmModel, format_capability_summary};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mono_text, pointer_on_hover, scroll_column, status_pill,
    tonal_section,
};
use crate::ui::settings::GatewayTab;

/// 详情抽屉内触发的宿主壳层动作（返回给 `inspector_overlay` 在 `&mut ShellView` 上执行）。
pub(super) enum InspectorHostAction {
    Close,
    NavigateNative {
        page: PageId,
        gateway_tab: Option<GatewayTab>,
        plugin_id: String,
    },
    UpgradeApp,
    PreviewInstall {
        id: String,
        display_name: String,
        source: Option<String>,
        host: PluginHost,
    },
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    RequestRemove(RemoveConfirmModel),
}

impl PluginInspectorState {
    fn render_update_banner(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
    ) -> Option<InspectorHostAction> {
        let p = self.palette;
        let mut host_action = None;
        let mut next_notice: Option<String> = None;

        match self.row.update.as_ref() {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !self.row.pinned => {
                let host = self.row.host;
                let is_updating = self.updating;
                let btn_label = if is_updating {
                    "更新中…".to_string()
                } else {
                    format!("更新 v{latest}")
                };
                tonal_section(ui, &p)
                    .p(12.0)
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(180.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                format!("发现新版本 v{latest}（当前 v{}）", self.row.version),
                            )
                            .w_fill();
                        });
                        let (clicked, upd_resp) =
                            ui.row().items_center().children_with_response(|ui| {
                                ui.button(btn_label)
                                    .primary()
                                    .loading(is_updating)
                                    .clicked()
                            });
                        record_debug_bounds(shell, "inspector-update-plugin", upd_resp.rect());
                        if is_updating {
                            record_debug_bounds(
                                shell,
                                "inspector-update-plugin-loading",
                                upd_resp.rect(),
                            );
                        }
                        if clicked {
                            let id_upd = self.row.id.clone();
                            next_notice = Some(format!("正在准备更新 {id_upd}…"));
                            host_action =
                                Some(InspectorHostAction::PreviewUpdate { id: id_upd, host });
                        }
                    });
            }
            Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => {
                ui.row()
                    .w_fill()
                    .p(12.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.warn_soft))
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(180.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.warn,
                                format!("新版 v{latest} 需升级客户端：{reason}"),
                            )
                            .w_fill();
                        });
                        if ui.button("升级客户端").outline().clicked() {
                            host_action = Some(InspectorHostAction::UpgradeApp);
                        }
                    });
            }
            Some(PluginUpdateStatus::LocalOnly { .. }) => {
                let switchable = self
                    .diagnostic
                    .as_ref()
                    .and_then(|d| d.switchable_source_id.as_deref());
                let host = self.row.host;
                tonal_section(ui, &p)
                    .p(12.0)
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(180.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if switchable.is_some() {
                                    p.warn
                                } else {
                                    p.text_secondary
                                },
                                if let Some(src) = switchable {
                                    format!(
                                        "当前为本地/单仓库来源，可切换至插件来源「{src}」自动检测更新。"
                                    )
                                } else {
                                    "当前为仅本地开发或手动安装来源，不会自动检查远端更新。".into()
                                },
                            )
                            .w_fill();
                        });
                        if switchable.is_some() && ui.button("切换官方源").outline().clicked()
                        {
                            let _ = self.tx.send(Command::SwitchPluginToRegistrySource {
                                id: self.row.id.clone(),
                                host,
                            });
                            next_notice = Some("正在切换至已订阅插件来源…".into());
                        }
                    });
            }
            Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
                let rep = self.diagnostic.as_ref().and_then(|d| {
                    d.replacement_id.as_deref().map(|id| {
                        (
                            id,
                            d.replacement_name.as_deref(),
                            d.replacement_source_id.as_deref(),
                            d.replacement_is_local,
                        )
                    })
                });
                if rep.is_some() || self.can_report_source_unavailable {
                    ui.row()
                        .w_fill()
                        .p(12.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.warn_soft))
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children(|ui| {
                            let msg = if let Some((rep_id, rep_name, _, _)) = rep {
                                let lbl =
                                    rep_name.filter(|s| !s.trim().is_empty()).unwrap_or(rep_id);
                                format!(
                                    "原插件已更名或下架，建议迁移至替代插件「{lbl}」（{rep_id}）。"
                                )
                            } else {
                                format!("无法检查更新：{reason}")
                            };
                            ui.column().w_fill().min_w(180.0).children(|ui| {
                                label(ui, type_scale::SUB, p.warn, msg).w_fill();
                            });
                            if let Some((rep_id, rep_name, rep_src, rep_local)) = rep {
                                let lbl =
                                    rep_name.filter(|s| !s.trim().is_empty()).unwrap_or(rep_id);
                                let rep_host = if rep_local {
                                    PluginHost::Local
                                } else {
                                    PluginHost::Gateway
                                };
                                if ui.button(format!("安装 {lbl}")).primary().clicked() {
                                    next_notice = Some(format!("正在加载替代插件 {rep_id}…"));
                                    host_action = Some(InspectorHostAction::PreviewInstall {
                                        id: rep_id.to_owned(),
                                        display_name: lbl.to_owned(),
                                        source: rep_src.map(str::to_owned),
                                        host: rep_host,
                                    });
                                }
                            }
                        });
                }
            }
            Some(PluginUpdateStatus::Rejected { reason, .. }) => {
                ui.column()
                    .w_fill()
                    .p(12.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.error_soft))
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.error,
                            format!("插件更新被拒绝：{reason}"),
                        )
                        .w_fill();
                    });
            }
            _ => {}
        }

        if let Some(msg) = next_notice {
            self.notice = Some(msg);
        }

        host_action
    }

    fn render_guide(
        &self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        has_schema_fields: bool,
    ) -> Option<InspectorHostAction> {
        let p = self.palette;
        let is_active_sync_plugin = shell
            .live
            .as_ref()
            .and_then(|l| l.sync.as_ref())
            .and_then(|s| s.sync_plugin_id.as_deref())
            .is_some_and(|pid| pid == self.row.id);
        let native_page = if is_active_sync_plugin {
            Some(NativeSettingsPage {
                page: PageId::Settings(SettingsSection::Sync),
                gateway_tab: None,
                title: "备份与同步",
                button: "前往备份与同步",
            })
        } else {
            native_settings_page(&self.row.slots).filter(|nav| {
                if shell.is_remote_workspace() && nav.page.is_local_only() {
                    return false;
                }
                match nav.page {
                    PageId::Mcp => shell.is_mcp_enabled(),
                    PageId::Skills => shell.is_skills_enabled(),
                    _ => true,
                }
            })
        };
        let guide_text = match (&native_page, &self.ui_error) {
            (_, Some(ui_err)) => Some(format!(
                "未能读取插件的设置界面（{ui_err}）。可点右上角的刷新按钮重试，或到页面底部展开「原始设置」修改。"
            )),
            (Some(nav), None) => Some(format!("日常设置请到「{}」页修改。", nav.title)),
            (None, None) if !has_schema_fields => Some(
                "这个插件没有图形化设置页。需要修改时，到页面底部展开「原始设置」。".to_string(),
            ),
            (None, None) => None,
        };

        let mut host_action = None;
        if let Some(msg) = guide_text {
            let (_, guide_resp) = tonal_section(ui, &p)
                .p(14.0)
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children_with_response(|ui| {
                    ui.column().w_fill().min_w(180.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &msg).w_fill();
                    });
                    if let Some(nav) = &native_page {
                        let btn = ui.button(nav.button);
                        let btn_resp = if has_schema_fields {
                            btn.outline().response()
                        } else {
                            btn.primary().response()
                        };
                        record_debug_bounds(shell, "inspector-open-native-page", btn_resp.rect());
                        if btn_resp.clicked() {
                            host_action = Some(InspectorHostAction::NavigateNative {
                                page: nav.page.clone(),
                                gateway_tab: nav.gateway_tab,
                                plugin_id: self.row.id.clone(),
                            });
                        }
                    }
                });
            record_debug_bounds(shell, "inspector-guide", guide_resp.rect());
        }
        host_action
    }

    fn render_raw_settings(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        is_gateway: bool,
        schema_has_allow_hosts: bool,
        clock_offset: Duration,
    ) {
        let p = self.palette;
        let mut load_mod_clicked = false;
        let mut save_raw_clicked = false;

        let (_, raw_sec_resp) = tonal_section(ui, &p)
            .p(14.0)
            .gap(10.0)
            .children_with_response(|ui| {
                let (_, toggle_resp) = ui
                    .row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children_with_response(|ui| {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            ui.icon(if self.show_raw_json {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(14.0)
                            .text_color(c(p.text_secondary));
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                "原始设置（开发者选项）",
                            );
                        });
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_tertiary,
                            "直接修改插件保存的原始数据",
                        );
                    });
                pointer_on_hover(ui, &toggle_resp);
                record_debug_bounds(shell, "inspector-toggle-raw-json", toggle_resp.rect());
                if toggle_resp.clicked() {
                    self.show_raw_json = !self.show_raw_json;
                }

                if self.show_raw_json {
                    if is_gateway && !schema_has_allow_hosts {
                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "额外允许访问的域名");
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "每行填写一个允许该插件额外访问的域名，留空表示不额外放行。",
                            );
                            ui.textarea(&mut self.hosts_input)
                                .h(80.0)
                                .placeholder("每行填写一个允许访问的域名，例如：\napi.example.com")
                                .w_fill();
                        });
                    }

                    if self.show_module_picker {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            ui.text_input(&mut self.module_input)
                                .placeholder("default")
                                .w_fill();
                            if ui
                                .button(if self.busy && !self.busy_saving {
                                    "读取中…"
                                } else {
                                    "读取"
                                })
                                .outline()
                                .disabled(self.busy)
                                .clicked()
                            {
                                load_mod_clicked = true;
                            }
                        });
                    } else {
                        let (_, pick_resp) = ui.row().children_with_response(|ui| {
                            label(ui, type_scale::SUB, p.accent_text(), "读取其他设置分组");
                        });
                        pointer_on_hover(ui, &pick_resp);
                        if pick_resp.clicked() {
                            self.show_module_picker = true;
                        }
                    }

                    ui.textarea(&mut self.settings_input)
                        .h(180.0)
                        .mono()
                        .placeholder("还没有读到当前设置，请点右上角的刷新按钮")
                        .w_fill();

                    let raw_blocked = self.raw_save_blocked();
                    save_row(
                        shell,
                        ui,
                        &p,
                        raw_blocked.filter(|_| !self.busy_saving),
                        |ui| {
                            let (clicked, save_resp) = ui.row().children_with_response(|ui| {
                                ui.button(if self.busy && self.busy_saving {
                                    "保存中…"
                                } else if self.busy {
                                    "读取中…"
                                } else {
                                    "保存原始设置"
                                })
                                .outline()
                                .disabled(self.busy || raw_blocked.is_some())
                                .clicked()
                            });
                            record_debug_bounds(shell, "inspector-save-raw", save_resp.rect());
                            if clicked {
                                save_raw_clicked = true;
                            }
                        },
                    );
                }
            });
        record_debug_bounds(shell, "inspector-raw-json-section", raw_sec_resp.rect());

        if load_mod_clicked {
            let trimmed = self.module_input.trim();
            let target = if trimmed.is_empty() {
                self.target_module()
            } else {
                trimmed.to_string()
            };
            self.load_module(target, clock_offset);
        }
        if save_raw_clicked {
            self.save_raw_json(clock_offset);
        }
    }

    pub(super) fn render_panel(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        clock_offset: Duration,
    ) -> Option<InspectorHostAction> {
        self.poll_inflight(ui, clock_offset);
        let target_mod = self.target_module();
        let module_changed = self.loaded_module.as_deref() != Some(target_mod.as_str());
        if self.needs_detail_load || (module_changed && !self.busy_saving) {
            self.needs_detail_load = false;
            self.load_module(target_mod, clock_offset);
        }
        self.ensure_schema_inputs();

        let p = self.palette;
        let (st, status_label) = friendly_plugin_status(&self.row);
        let display_name = if self.row.name.trim().is_empty() {
            self.row.id.clone()
        } else {
            self.row.name.clone()
        };
        let is_gateway = self.row.host == PluginHost::Gateway;
        let cap_rows = format_capability_summary(&self.row.capabilities);

        let schema = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned();
        let has_schema_fields = schema.as_ref().is_some_and(|s| !s.fields.is_empty());
        let schema_has_allow_hosts = schema.as_ref().is_some_and(|s| {
            s.fields
                .iter()
                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
        });

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &self.describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(s) = &desc.config_schema {
                for act in &s.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }
        let decl_nodes: Vec<DeclNode> = self
            .describe
            .as_ref()
            .map(|d| d.nodes.clone())
            .unwrap_or_default();
        let status_view = self.status_view.clone();

        let mut host_action: Option<InspectorHostAction> = None;
        let mut reload_ui_clicked = false;
        let mut save_schema_clicked = false;
        let has_unsaved_schema = has_schema_fields && self.has_unsaved_schema_changes();
        let show_generic_action_result = self.latest_action_result.is_some();

        let icon_svg = shell
            .live
            .as_ref()
            .and_then(|l| l.plugin_icon_svg(&self.row.id))
            .map(str::to_string);

        ui.column().fill().overflow_hidden().children(|ui| {
            // Header
            ui.row()
                .w_fill()
                .px(20.0)
                .py(16.0)
                .items_start()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_start()
                        .gap(12.0)
                        .children(|ui| {
                            plugin_icon_tile(
                                ui,
                                &p,
                                icon_svg.as_deref(),
                                &self.row.slots,
                                self.row.active,
                            );
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .children(|ui| {
                                        label(ui, type_scale::GROUP, p.text_primary, &display_name);
                                        status_pill(ui, &p, st, status_label);
                                    });
                                mono_text(
                                    ui,
                                    p.text_secondary,
                                    format!(
                                        "{} · v{} · {}",
                                        self.row.id,
                                        self.row.version,
                                        PluginCategory::slot_label(&self.row.slots)
                                    ),
                                )
                                .w_fill();
                                if !self.description.trim().is_empty() {
                                    label(ui, type_scale::SUB, p.text_secondary, &self.description)
                                        .w_fill();
                                }
                            });
                        });

                    ui.row().items_center().gap(4.0).children(|ui| {
                        let reload_resp = ui
                            .button("刷新插件设置")
                            .icon(IconName::Refresh)
                            .ghost()
                            .icon_only()
                            .tooltip("重新读取插件设置与状态")
                            .response();
                        record_debug_bounds(shell, "inspector-reload-ui", reload_resp.rect());
                        if reload_resp.clicked() {
                            reload_ui_clicked = true;
                        }

                        let close_resp = ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .ghost()
                            .icon_only()
                            .tooltip("关闭详情")
                            .response();
                        record_debug_bounds(shell, "inspector-close", close_resp.rect());
                        if close_resp.clicked() {
                            host_action = Some(InspectorHostAction::Close);
                        }
                    });
                });
            hairline_h(ui, &p);

            // Scrollable Body (isolated scroll state per plugin_id)
            let (_, body_resp) =
                ui.column()
                    .fill()
                    .overflow_hidden()
                    .children_with_response(|ui| {
                        ui.key(plugin_inspector_scroll_id(&self.row.id), |ui| {
                            scroll_column(ui)
                            .px(20.0)
                            .pt(16.0)
                            .pb(28.0)
                            .gap(14.0)
                            .children(|ui| {
                                if !has_schema_fields {
                                    if let Some(err) = &self.error {
                                        ui.column()
                                            .w_fill()
                                            .p(10.0)
                                            .rounded(8.0)
                                            .bg(c(p.error_soft))
                                            .children(|ui| {
                                                label(ui, type_scale::SUB, p.error, err).w_fill();
                                            });
                                    }
                                    if let Some(msg) = &self.notice {
                                        ui.column()
                                            .w_fill()
                                            .p(10.0)
                                            .rounded(8.0)
                                            .bg(c(p.ok_soft))
                                            .children(|ui| {
                                                label(ui, type_scale::SUB, p.ok, msg).w_fill();
                                            });
                                    }
                                }
                                if let Some(act) = self.render_update_banner(shell, ui) {
                                    host_action = Some(act);
                                }

                                for &section in &INSPECTOR_SECTION_ORDER {
                                    match section {
                                        InspectorSection::Status => {
                                            if let Some(sv) = &status_view {
                                                self.render_status_view(ui, sv);
                                            } else if self.ui_loading {
                                                tonal_section(ui, &p).p(12.0).children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        "正在加载插件设置界面…",
                                                    )
                                                    .w_fill();
                                                });
                                            }
                                        }
                                        InspectorSection::Guide => {
                                            if let Some(act) =
                                                self.render_guide(shell, ui, has_schema_fields)
                                            {
                                                host_action = Some(act);
                                            }
                                        }
                                        InspectorSection::SchemaForm => {
                                            if let Some(s) =
                                                schema.as_ref().filter(|s| !s.fields.is_empty())
                                            {
                                                self.render_schema_form_section(ui, s);
                                            }
                                        }
                                        InspectorSection::Actions => {
                                            self.render_actions_section(
                                                shell,
                                                ui,
                                                &all_actions,
                                                clock_offset,
                                            );
                                            if show_generic_action_result {
                                                self.render_generic_action_result_section(
                                                    shell,
                                                    ui,
                                                    &all_actions,
                                                );
                                            }
                                        }
                                        InspectorSection::DeclNodes => {
                                            self.render_decl_nodes_section(shell, ui, &decl_nodes);
                                        }
                                        InspectorSection::Permissions => {
                                            tonal_section(ui, &p).p(14.0).gap(6.0).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::GROUP,
                                                    p.text_primary,
                                                    "已授权权限与来源",
                                                );
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    format!(
                                                        "来源：{} · 运行环境：{}",
                                                        self.row.source,
                                                        self.row.host.label()
                                                    ),
                                                )
                                                .w_fill();
                                                if cap_rows.is_empty() {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        "该插件未申请额外的网络或本地文件访问权限。",
                                                    )
                                                    .w_fill();
                                                } else {
                                                    for (k, v) in &cap_rows {
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_secondary,
                                                            format!("{k}：{v}"),
                                                        )
                                                        .w_fill();
                                                    }
                                                }
                                            });
                                        }
                                        InspectorSection::RawJson => {
                                            self.render_raw_settings(
                                                shell,
                                                ui,
                                                is_gateway,
                                                schema_has_allow_hosts,
                                                clock_offset,
                                            );
                                        }
                                    }
                                }
                            });
                        });
                    });
            record_debug_bounds(shell, "inspector-body", body_resp.rect());

            // Sticky Save Bar OUTSIDE scroll container for declarative ConfigSchema forms
            if has_schema_fields {
                hairline_h(ui, &p);
                let (_, bar_resp) = ui
                    .column()
                    .w_fill()
                    .px(20.0)
                    .py(10.0)
                    .bg(c(p.surface_container))
                    .gap(8.0)
                    .children_with_response(|ui| {
                        if let Some(err) = &self.error {
                            ui.column()
                                .w_fill()
                                .px(10.0)
                                .py(8.0)
                                .rounded(8.0)
                                .bg(c(p.error_soft))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err).w_fill();
                                });
                        }
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                let (_, status_resp) = ui
                                    .row()
                                    .w_fill()
                                    .min_w(180.0)
                                    .items_center()
                                    .gap(6.0)
                                    .children_with_response(|ui| {
                                        if self.busy && self.busy_saving {
                                            ui.icon(IconName::Refresh)
                                                .size(13.0)
                                                .text_color(c(p.info));
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "正在保存设置…",
                                            )
                                            .w_fill();
                                        } else if !self.detail_loaded {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                SAVE_BLOCKED_NOT_LOADED,
                                            )
                                            .w_fill();
                                        } else if has_unsaved_schema {
                                            dot(ui, &p, Status::Warn);
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.warn,
                                                "有未保存的更改",
                                            )
                                            .w_fill();
                                        } else if let Some(msg) = &self.notice {
                                            dot(ui, &p, Status::Ok);
                                            label(ui, type_scale::SUB, p.ok, msg).w_fill();
                                        } else {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "配置已与当前运行状态同步",
                                            )
                                            .w_fill();
                                        }
                                    });
                                if !self.detail_loaded && !self.busy_saving {
                                    record_debug_bounds(
                                        shell,
                                        "inspector-save-blocked",
                                        status_resp.rect(),
                                    );
                                    record_debug_bounds(
                                        shell,
                                        "inspector-schema-save-blocked",
                                        status_resp.rect(),
                                    );
                                } else if has_unsaved_schema {
                                    record_debug_bounds(
                                        shell,
                                        "inspector-dirty-indicator",
                                        status_resp.rect(),
                                    );
                                }

                                let (clicked, save_resp) = ui.row().children_with_response(|ui| {
                                    ui.button(if self.busy && self.busy_saving {
                                        "保存中…"
                                    } else if self.busy {
                                        "读取中…"
                                    } else {
                                        "保存设置"
                                    })
                                    .primary()
                                    .disabled(self.busy || !self.detail_loaded)
                                    .clicked()
                                });
                                record_debug_bounds(
                                    shell,
                                    "inspector-save-schema",
                                    save_resp.rect(),
                                );
                                if clicked {
                                    save_schema_clicked = true;
                                }
                            });
                    });
                record_debug_bounds(shell, "inspector-sticky-save-bar", bar_resp.rect());
            }

            // Footer
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .px(20.0)
                .py(12.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        let host = self.row.host;
                        if self.row.active
                            && ui.button("重新加载").ghost().disabled(self.updating).clicked()
                        {
                            let _ = self.tx.send(Command::ReloadPlugin {
                                id: self.row.id.clone(),
                                host,
                            });
                            self.notice = Some("已发送重新加载请求".into());
                        }
                        let pin_lbl = if self.row.pinned {
                            "解除锁定"
                        } else {
                            "锁定版本"
                        };
                        if ui.button(pin_lbl).ghost().disabled(self.updating).clicked() {
                            let _ = self.tx.send(Command::SetPluginPinned {
                                id: self.row.id.clone(),
                                host,
                                pinned: !self.row.pinned,
                            });
                        }
                        if self.row.can_rollback
                            && ui
                                .button("恢复旧版本")
                                .ghost()
                                .disabled(self.updating)
                                .clicked()
                        {
                            let _ = self.tx.send(Command::Rollback {
                                id: self.row.id.clone(),
                                host,
                            });
                        }
                    });

                    if ui
                        .button("卸载插件")
                        .danger()
                        .ghost()
                        .disabled(self.updating)
                        .clicked()
                    {
                        host_action =
                            Some(InspectorHostAction::RequestRemove(RemoveConfirmModel {
                                id: self.row.id.clone(),
                                name: self.row.name.clone(),
                                version: self.row.version.clone(),
                                host: self.row.host,
                                slots: self.row.slots.clone(),
                                active: self.row.active,
                            }));
                    }
                });
        });

        if save_schema_clicked && let Some(s) = schema.as_ref() {
            self.save_schema_form(s, clock_offset);
        }

        if reload_ui_clicked {
            let _ = self.tx.send(Command::LoadPluginUi(self.row.id.clone()));
            let m = self.target_module();
            self.load_module(m, clock_offset);
        }

        // Local secret add/edit modal when triggered from FieldKind::Secret
        let secret_outcome = self
            .secret_modal
            .as_mut()
            .map(|modal| modal.render(ui, &p, &self.tx));
        if let Some(outcome) = secret_outcome {
            if outcome.closed {
                self.secret_modal = None;
            }
            if let Some(msg) = outcome.notice {
                self.notice = Some(msg);
            }
            if outcome.added_pool.is_some() || outcome.updated_pool.is_some() {
                let _ = self.tx.send(Command::LoadPluginUi(self.row.id.clone()));
            }
            if let Some(pool) = outcome.added_pool {
                let enabled_key = format!("{pool}_enabled");
                if self.bool_fields.get(&enabled_key) == Some(&false) {
                    self.bool_fields.insert(enabled_key, true);
                }
            }
        }

        host_action
    }
}
