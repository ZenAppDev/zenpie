use crate::ui::components::{
    ContainerDynExt, c, hairline_h, label, modal_footer_bar, modal_header_bar, modal_window_sized,
    mono_text, pointer_on_hover, scroll_column, state_layer_hover, tonal_card,
};
use cpui::Ui;
use cpui_icons::IconName;

use super::plugin_icon_tile;
use super::search::with_plugins_ui_mut;
use crate::ui::ShellView;
use crate::ui::motion::entrance;
use crate::ui::state::{ApprovalLoadingContext, ApprovalModalState};
use desktop_model::plugins::{PluginHost, RemoveConfirmModel, resolve_installed_description};
use desktop_model::session::Command;
use desktop_model::shell::PluginCategory;
use desktop_model::tokens::type_scale;

pub(super) struct InstallPreviewSpec {
    pub(super) id: String,
    pub(super) display_name: String,
    pub(super) description: Option<String>,
    pub(super) target_version: Option<String>,
    pub(super) source: Option<String>,
    pub(super) host: PluginHost,
    pub(super) loading_message: Option<String>,
}

fn reset_checksums(shell: &ShellView) {
    with_plugins_ui_mut(shell, |st| {
        st.approval_checksums_expanded = false;
        st.approval_checksums_key = None;
    });
}

fn remove_impact_text(slots: &[String]) -> &'static str {
    let has = |k: &str| slots.iter().any(|s| s == k);
    if has("router") {
        "卸载后将停用并清理该路由插件的独立运行数据；你在「路由与转发」中配置的默认模型、自定义路由与别名会安全保留，但多供应商自动故障转移与逻辑路线选路将暂停（直连 provider/model 仍可使用）。随时可在插件市场重新安装恢复。"
    } else if has("protocol") {
        "卸载后将停用跨协议格式转换，相同协议的请求直接转发不受影响；已保存的兼容设置会保留，重新安装后即可恢复。"
    } else if has("mcp") {
        "卸载后将暂停外部 MCP 服务与扩展工具的统一分发；已登记的远程 MCP 服务清单与加密密钥会安全保留，重新安装后可继续使用。"
    } else if has("skills") {
        "卸载后将暂停技能库分发与更新；本机已保存的技能文件、全局规则与 AI 工具配置备份会完整保留。"
    } else {
        "卸载后会立即停用该插件并清理其安装包与插件独立设置；你已保存的密钥、模型路线、技能库与 AI 工具配置备份会安全保留。"
    }
}

impl ShellView {
    pub(super) fn render_remove_confirm_modal(
        &mut self,
        ui: &mut Ui<'_>,
        model: &RemoveConfirmModel,
    ) {
        let p = *self.palette();
        let display_name = if model.name.trim().is_empty() {
            &model.id
        } else {
            &model.name
        };
        let shown = entrance(ui, "plugin-remove-modal", self.reduce_motion, 0.16);
        let remove_icon = self
            .live
            .as_ref()
            .and_then(|l| l.plugin_icon_svg(&model.id))
            .map(str::to_string);
        let (mut cancel_clicked, mut confirm_clicked) = (false, false);

        let modal = modal_window_sized(ui, &p, 500.0, 440.0, shown, true, |ui| {
            cancel_clicked |=
                modal_header_bar(ui, &p, "确认卸载插件", Some(display_name)).clicked();
            scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                tonal_card(ui, &p).p(12.0).show(|ui| {
                    ui.row().w_fill().min_w(0.0).items_center().gap(10.0).show(|ui| {
                        plugin_icon_tile(ui, &p, remove_icon.as_deref(), &model.slots, model.active);
                        ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, format!("{display_name}  v{}", model.version)).w_fill();
                            label(ui, type_scale::SUB, p.text_secondary, format!("分类：{} · 运行环境：{} · ID：{}", PluginCategory::slot_label(&model.slots), model.host.label(), model.id)).w_fill();
                        });
                    });
                });
                label(ui, type_scale::BODY, p.text_secondary, remove_impact_text(&model.slots)).w_fill();
                if model.active {
                    let warn = if model.host == PluginHost::Local {
                        "该插件当前正在启用中，卸载后将从列表中移除，已写入的 AI 工具配置文件保持不变。"
                    } else {
                        "该插件当前正在运行，卸载前会等待正在处理的请求完成后再移除。"
                    };
                    ui.column().w_fill().px(12.0).py(8.0).rounded(8.0).bg(c(p.warn_soft)).show(|ui| {
                        label(ui, type_scale::SUB, p.warn, warn).w_fill();
                    });
                }
            });
            modal_footer_bar(ui, &p, |ui| {
                cancel_clicked |= ui.button("取消").ghost().clicked();
                confirm_clicked |= ui.button("确认卸载").danger().clicked();
            });
        });

        if cancel_clicked || modal.should_close() {
            if let Some(live) = &mut self.live {
                live.pending_remove = None;
            }
        } else if confirm_clicked {
            let (id, host) = (model.id.clone(), model.host);
            if let Some(live) = &mut self.live {
                let _ = live.tx.send(Command::RemovePlugin {
                    id: id.clone(),
                    host,
                });
                live.pending_remove = None;
                live.message = Some(format!("正在卸载插件 {id}…"));
            }
            if self.inspected_plugin_id.as_deref() == Some(id.as_str()) {
                self.clear_plugin_inspector();
            }
        }
    }

    pub(super) fn start_install_preview(&mut self, spec: InstallPreviewSpec) {
        reset_checksums(self);
        let Some(live) = &mut self.live else { return };
        live.approval_request_seq = live.approval_request_seq.wrapping_add(1).max(1);
        let request_id = live.approval_request_seq;
        let display_name = if spec.display_name.trim().is_empty() {
            spec.id.clone()
        } else {
            spec.display_name
        };
        let description = spec
            .description
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty())
            .or_else(|| {
                let fb = resolve_installed_description(
                    &spec.id,
                    live.local_plugins.as_ref(),
                    live.remote_catalog.as_ref(),
                )
                .trim();
                (!fb.is_empty()).then(|| fb.to_string())
            });
        let target_version = spec
            .target_version
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                live.remote_catalog
                    .as_ref()?
                    .catalog
                    .iter()
                    .find(|i| i.entry.id == spec.id)
                    .map(|i| i.entry.version.clone())
                    .filter(|v| !v.trim().is_empty())
            });
        live.message = Some(
            spec.loading_message
                .unwrap_or_else(|| format!("正在拉取「{display_name}」安装包信息与权限说明…")),
        );
        live.approval = Some(ApprovalModalState::Loading(ApprovalLoadingContext {
            request_id,
            plugin_id: spec.id.clone(),
            display_name,
            description,
            target_version,
            source: spec.source.clone(),
            host: spec.host,
        }));
        let _ = live.tx.send(Command::PreviewInstall {
            request_id,
            id: spec.id,
            source: spec.source,
            host: spec.host,
        });
    }

    pub(super) fn render_approval_modal(&mut self, ui: &mut Ui<'_>, modal: &ApprovalModalState) {
        let p = *self.palette();
        let shown = entrance(ui, "plugin-approval-modal", self.reduce_motion, 0.16);
        let hover = state_layer_hover(&p, false);
        let (mut close_clicked, mut toggle_checksums) = (false, false);
        let mut apply_enable_choice = None;
        let mut retry_ctx = None;

        let checksums_expanded = match modal {
            ApprovalModalState::Ready(d) => {
                let key = format!("{}@{}", d.plugin_id, d.new_combined_sha256);
                with_plugins_ui_mut(self, |st| {
                    if st.approval_checksums_key.as_deref() != Some(key.as_str()) {
                        st.approval_checksums_key = Some(key);
                        st.approval_checksums_expanded = false;
                    }
                    st.approval_checksums_expanded
                })
            }
            _ => false,
        };
        let (plugin_id, title) = match modal {
            ApprovalModalState::Loading(ctx) | ApprovalModalState::Failed { context: ctx, .. } => {
                let t = match ctx
                    .target_version
                    .as_deref()
                    .filter(|v| !v.trim().is_empty())
                {
                    Some(v) => format!("{} · 安装前权限确认 · v{v}", ctx.plugin_id),
                    None => format!("{} · 安装前权限确认", ctx.plugin_id),
                };
                (ctx.plugin_id.as_str(), t)
            }
            ApprovalModalState::Ready(d) => {
                let ver = match &d.from_version {
                    Some(from) => format!("v{from} → v{}", d.to_version),
                    None => format!("安装前权限确认 · v{}", d.to_version),
                };
                (d.plugin_id.as_str(), format!("{} · {ver}", d.plugin_id))
            }
        };
        let ready_desc = match modal {
            ApprovalModalState::Ready(d) => {
                let text = self
                    .live
                    .as_ref()
                    .map(|l| {
                        resolve_installed_description(
                            &d.plugin_id,
                            l.local_plugins.as_ref(),
                            l.remote_catalog.as_ref(),
                        )
                        .trim()
                        .to_string()
                    })
                    .unwrap_or_default();
                Some(if text.is_empty() {
                    "暂无插件功能简介。".into()
                } else {
                    text
                })
            }
            _ => None,
        };
        let icon_svg = self
            .live
            .as_ref()
            .and_then(|l| l.plugin_icon_svg(plugin_id))
            .map(str::to_string);
        let slots: Vec<String> = self
            .live
            .as_ref()
            .and_then(|l| {
                l.local_plugins
                    .as_ref()
                    .and_then(|lp| lp.installed.iter().find(|r| r.id == plugin_id))
                    .map(|r| r.slots.clone())
                    .or_else(|| {
                        l.remote_catalog
                            .as_ref()?
                            .catalog
                            .iter()
                            .find(|c| c.entry.id == plugin_id)
                            .map(|c| c.entry.slots.iter().map(|s| s.slot.clone()).collect())
                    })
            })
            .unwrap_or_default();

        let modal_out = modal_window_sized(ui, &p, 580.0, 620.0, shown, true, |ui| {
            ui.row()
                .w_fill()
                .px(20.0)
                .py(15.0)
                .items_center()
                .justify_between()
                .gap(10.0)
                .show(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(10.0)
                        .show(|ui| {
                            plugin_icon_tile(ui, &p, icon_svg.as_deref(), &slots, true);
                            label(ui, type_scale::GROUP, p.text_primary, &title).w_fill();
                        });
                    close_clicked |= ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .ghost()
                        .icon_only()
                        .tooltip("关闭")
                        .clicked();
                });
            hairline_h(ui, &p);

            match modal {
                ApprovalModalState::Loading(ctx) => {
                    scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                        if let Some(desc) = &ctx.description {
                            label(ui, type_scale::BODY, p.text_secondary, desc).w_fill();
                        } else {
                            ui.column().w_fill().gap(6.0).show(|ui| {
                                ui.skeleton().w_fill().h(13.0).rounded(4.0);
                                ui.skeleton().w(360.0).h(13.0).rounded(4.0);
                            });
                        }
                        tonal_card(ui, &p).p(12.0).show(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .show(|ui| {
                                    ui.skeleton().w(340.0).h(13.0).rounded(4.0);
                                    ui.skeleton().w(14.0).h(14.0).rounded(4.0);
                                });
                        });
                        hairline_h(ui, &p);
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            ui.spinner().size(14.0);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "正在拉取「{}」安装包信息并核验权限清单…",
                                    ctx.display_name
                                ),
                            )
                            .w_fill();
                        });
                        for w in [300.0_f32, 220.0_f32] {
                            ui.column()
                                .w_fill()
                                .px(10.0)
                                .py(8.0)
                                .rounded(8.0)
                                .bg(c(p.surface_container))
                                .show(|ui| {
                                    ui.skeleton().w(w).h(13.0).rounded(4.0);
                                });
                        }
                    });
                    modal_footer_bar(ui, &p, |ui| {
                        let _ = ui.button("仅安装").outline().disabled(true);
                        let _ = ui.button("加载中…").primary().disabled(true);
                    });
                }
                ApprovalModalState::Ready(d) => {
                    let is_first = d.from_version.is_none();
                    scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                        if let Some(desc) = ready_desc.as_deref() {
                            label(ui, type_scale::BODY, p.text_secondary, desc).w_fill();
                        }
                        tonal_card(ui, &p).p(12.0).gap(8.0).show(|ui| {
                            let (_, toggle_resp) = ui
                                .row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .rounded(6.0)
                                .hover(|s| s.bg(hover))
                                .show_with_response(|ui| {
                                    mono_text(
                                        ui,
                                        p.text_secondary,
                                        format!("来源仓库：{}", d.repository),
                                    )
                                    .w_fill()
                                    .truncate();
                                    ui.icon(if checksums_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(14.0)
                                    .text_color(c(p.text_tertiary));
                                });
                            pointer_on_hover(ui, &toggle_resp);
                            toggle_checksums = toggle_resp.clicked();
                            if checksums_expanded {
                                hairline_h(ui, &p);
                                ui.column().w_fill().gap(4.0).show(|ui| {
                                    for line in [
                                        format!("完整来源：{}", d.repository),
                                        format!("安装包校验值：{}", d.package_sha256),
                                        format!("完整校验值：{}", d.new_combined_sha256),
                                    ] {
                                        mono_text(ui, p.text_secondary, line).w_fill().selectable();
                                    }
                                });
                            }
                        });
                        hairline_h(ui, &p);
                        let risk_fg = if d.high_risk_amber {
                            p.warn
                        } else {
                            p.text_primary
                        };
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            ui.icon(if d.high_risk_amber {
                                IconName::Warning
                            } else {
                                IconName::Success
                            })
                            .size(16.0)
                            .text_color(c(if d.high_risk_amber { p.warn } else { p.ok }));
                            label(ui, type_scale::BODY, risk_fg, d.permission_summary()).w_fill();
                        });
                        for line in &d.permission_diffs {
                            ui.column()
                                .w_fill()
                                .px(10.0)
                                .py(6.0)
                                .rounded(8.0)
                                .bg(c(p.warn_soft))
                                .show(|ui| {
                                    mono_text(
                                        ui,
                                        p.warn,
                                        format!("+ [{}] {}", line.category, line.value),
                                    )
                                    .w_fill();
                                });
                        }
                    });
                    modal_footer_bar(ui, &p, |ui| {
                        if is_first {
                            if ui.button("仅安装").outline().clicked() {
                                apply_enable_choice = Some(false);
                            }
                            if ui.button(d.primary_action).primary().clicked() {
                                apply_enable_choice = Some(true);
                            }
                        } else {
                            close_clicked |= ui.button("取消").ghost().clicked();
                            if ui.button(d.primary_action).primary().clicked() {
                                apply_enable_choice = Some(false);
                            }
                        }
                    });
                }
                ApprovalModalState::Failed { context, error } => {
                    scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                        ui.column()
                            .w_fill()
                            .p(12.0)
                            .gap(6.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .show(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(0.0)
                                    .items_center()
                                    .gap(8.0)
                                    .show(|ui| {
                                        ui.icon(IconName::Warning)
                                            .size(16.0)
                                            .text_color(c(p.error));
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.error,
                                            format!(
                                                "无法获取「{}」安装包信息与权限说明",
                                                context.display_name
                                            ),
                                        )
                                        .w_fill();
                                    });
                                label(ui, type_scale::SUB, p.error, error).w_fill();
                            });
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "请检查网络连接或插件来源仓库可访问性后重试。",
                        )
                        .w_fill();
                    });
                    modal_footer_bar(ui, &p, |ui| {
                        close_clicked |= ui.button("关闭").ghost().clicked();
                        if ui.button("重试").primary().clicked() {
                            retry_ctx = Some(context.clone());
                        }
                    });
                }
            }
        });

        if toggle_checksums {
            with_plugins_ui_mut(self, |st| {
                st.approval_checksums_expanded = !st.approval_checksums_expanded
            });
        }
        if close_clicked || modal_out.should_close() {
            reset_checksums(self);
            if let Some(live) = &mut self.live {
                live.approval = None;
            }
        } else if let Some(ctx) = retry_ctx {
            self.start_install_preview(InstallPreviewSpec {
                id: ctx.plugin_id,
                display_name: ctx.display_name,
                description: ctx.description,
                target_version: ctx.target_version,
                source: ctx.source,
                host: ctx.host,
                loading_message: None,
            });
        } else if let Some(enable_after_install) = apply_enable_choice
            && let ApprovalModalState::Ready(d) = modal
        {
            let (dialog, sha, is_first) = (
                d.clone(),
                d.new_combined_sha256.clone(),
                d.from_version.is_none(),
            );
            reset_checksums(self);
            if let Some(live) = &mut self.live {
                let updating_id = (!is_first).then(|| dialog.plugin_id.clone());
                if live
                    .tx
                    .send(Command::ConfirmApply {
                        dialog,
                        confirmed_sha256: sha,
                        enable_after_install,
                    })
                    .is_ok()
                    && let Some(pid) = updating_id
                {
                    live.updating_plugins.insert(pid);
                }
                live.approval = None;
                live.message = Some(
                    if !is_first {
                        "正在更新插件…"
                    } else if enable_after_install {
                        "正在安装并启用插件…"
                    } else {
                        "正在安装插件…"
                    }
                    .into(),
                );
            }
        }
    }
}
