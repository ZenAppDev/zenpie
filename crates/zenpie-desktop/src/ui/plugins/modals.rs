//! 原生权限确认弹窗（保留 `"确认并安装"` / `"确认并更新"`）、卸载二次确认弹窗及声明式密钥添加/编辑弹窗（CPUI 即时模式）。

use std::time::Duration;

use cpui::{Color, Place, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use zenpie_api::{AddPoolKeyRequest, PoolKeyStatus, UpdatePoolKeyRequest};

use crate::hub;
use crate::plugins::{ApprovalDialogModel, PluginHost, RemoveConfirmModel};
use crate::session::Command;
use crate::shell::PluginCategory;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, label, mono_text, tonal_section,
};
use crate::ui::motion::overlay_shadow;

/// 声明式 `FieldKind::Secret` 字段的添加/修改密钥本地弹窗状态。
pub(super) struct SecretKeyModalState {
    pub(super) plugin_id: String,
    pub(super) pool: String,
    pub(super) title: String,
    pub(super) edit_key_id: Option<u64>,
    pub(super) label_input: String,
    pub(super) secret_input: String,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    inflight: Option<UnboundedReceiver<(bool, Result<hub::Response, String>)>>,
}

impl SecretKeyModalState {
    pub(super) fn new_add(plugin_id: String, pool: String, title: String) -> Self {
        Self {
            plugin_id,
            pool,
            title,
            edit_key_id: None,
            label_input: String::new(),
            secret_input: String::new(),
            busy: false,
            error: None,
            inflight: None,
        }
    }

    pub(super) fn new_edit(plugin_id: String, pool: String, key: &PoolKeyStatus) -> Self {
        Self {
            plugin_id,
            pool,
            title: "修改密钥".into(),
            edit_key_id: Some(key.id),
            label_input: key.label.clone(),
            secret_input: String::new(),
            busy: false,
            error: None,
            inflight: None,
        }
    }

    /// 轮询在途保存结果；若保存成功应关闭弹窗则返回 `Some(notice)`。
    pub(super) fn poll_inflight(&mut self, ui: &mut Ui<'_>) -> Option<String> {
        let mut rx = self.inflight.take()?;
        match rx.try_recv() {
            Ok((_, Ok(_))) => {
                self.busy = false;
                Some("密钥已加密保存".into())
            }
            Ok((_, Err(err))) => {
                self.busy = false;
                self.error = Some(err);
                None
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                self.inflight = Some(rx);
                ui.request_repaint_after(Duration::from_millis(50));
                None
            }
            Err(mpsc::error::TryRecvError::Disconnected) => {
                self.busy = false;
                self.error = Some("保存响应中断".into());
                None
            }
        }
    }

    /// 渲染密钥添加/修改弹窗；返回 `(closed, saved_notice)`。
    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> (bool, Option<String>) {
        if let Some(notice) = self.poll_inflight(ui) {
            return (true, Some(notice));
        }

        let is_edit = self.edit_key_id.is_some();
        let scrim = Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 });
        let (blur, oy, shadow_col) = overlay_shadow(p);
        let mut close_clicked = false;
        let mut submit_clicked = false;

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                ui.column()
                    .w(440.0)
                    .max_w(480.0)
                    .p(22.0)
                    .gap(12.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, c(p.border_strong))
                    .shadow(blur, oy, shadow_col)
                    .children(|ui| {
                        label(ui, type_scale::H1, p.text_primary, &self.title);
                        if let Some(err) = &self.error {
                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .rounded(8.0)
                                .bg(c(p.error_soft))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err);
                                });
                        }
                        label(ui, type_scale::SUB, p.text_secondary, "备注名称（选填）");
                        ui.text_input(&mut self.label_input)
                            .placeholder("例如：主账号 / 备用密钥")
                            .w_fill();
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            if is_edit {
                                "新密钥值（留空则仅修改备注）"
                            } else {
                                "密钥值（本地加密保存）"
                            },
                        );
                        let secret_resp = ui
                            .text_input(&mut self.secret_input)
                            .placeholder("sk-…")
                            .password()
                            .revealable()
                            .w_fill()
                            .response();
                        if secret_resp.submitted() {
                            submit_clicked = true;
                        }

                        hairline_h(ui, p);
                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().disabled(self.busy).clicked() {
                                close_clicked = true;
                            }
                            if ui
                                .button(if self.busy {
                                    "保存中…"
                                } else {
                                    "保存密钥"
                                })
                                .primary()
                                .disabled(self.busy)
                                .clicked()
                            {
                                submit_clicked = true;
                            }
                        });
                    });
            });

        if ui.take_key(cpui::Key::Escape) && !self.busy {
            close_clicked = true;
        }

        if submit_clicked && !self.busy {
            let trimmed_label = self.label_input.trim().to_string();
            let trimmed_secret = self.secret_input.trim().to_string();
            if let Some(key_id) = self.edit_key_id {
                let req = hub::Request::UpdatePoolKey {
                    plugin: self.plugin_id.clone(),
                    pool: self.pool.clone(),
                    key_id,
                    req: UpdatePoolKeyRequest {
                        label: Some(trimmed_label),
                        secret: (!trimmed_secret.is_empty()).then_some(trimmed_secret),
                        weight: None,
                        priority: None,
                    },
                };
                self.dispatch(tx, req);
            } else if trimmed_secret.is_empty() {
                self.error = Some("请填写密钥值".into());
            } else {
                let req = hub::Request::AddPoolKey {
                    plugin: self.plugin_id.clone(),
                    pool: self.pool.clone(),
                    req: AddPoolKeyRequest {
                        label: if trimmed_label.is_empty() {
                            "默认密钥".into()
                        } else {
                            trimmed_label
                        },
                        secret: trimmed_secret,
                        weight: 1,
                        priority: 0,
                    },
                };
                self.dispatch(tx, req);
            }
        }

        (close_clicked, None)
    }

    fn dispatch(&mut self, tx: &UnboundedSender<Command>, request: hub::Request) {
        self.busy = true;
        self.error = None;
        let (reply_tx, reply_rx) = mpsc::unbounded_channel();
        if tx
            .send(Command::Hub {
                request: Box::new(request),
                reply: reply_tx,
            })
            .is_err()
        {
            self.busy = false;
            self.error = Some("本地服务连接已关闭".into());
            return;
        }
        self.inflight = Some(reply_rx);
    }
}

impl ShellView {
    /// 渲染卸载二次确认弹窗。
    pub(super) fn render_remove_confirm_modal(
        &mut self,
        ui: &mut Ui<'_>,
        model: &RemoveConfirmModel,
    ) {
        let p = *self.palette();
        let display_name = if model.name.trim().is_empty() {
            model.id.clone()
        } else {
            model.name.clone()
        };
        let scrim = Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 });
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let mut cancel_clicked = false;
        let mut confirm_clicked = false;

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                ui.column()
                    .w(500.0)
                    .max_w(540.0)
                    .p(22.0)
                    .gap(14.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, c_alpha(p.error, 0.45))
                    .shadow(blur, oy, shadow_col)
                    .children(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            ui.icon(IconName::Warning)
                                .size(18.0)
                                .text_color(c(p.error));
                            label(ui, type_scale::H1, p.text_primary, "确认卸载插件");
                        });

                        bounded_scroll_box(ui, 360.0).gap(10.0).children(|ui| {
                            tonal_section(ui, &p).p(12.0).gap(4.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("{display_name}  v{}", model.version),
                                );
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "分类：{} · 运行环境：{} · ID：{}",
                                        PluginCategory::slot_label(&model.slots),
                                        model.host.label(),
                                        model.id
                                    ),
                                );
                            });

                            label(
                                ui,
                                type_scale::BODY,
                                p.text_secondary,
                                "卸载后会立即停用该插件并清理安装文件；你已保存的密钥、技能库与 AI 工具配置备份会安全保留。",
                            );

                            if model.active {
                                let active_warn = if model.host == PluginHost::Local {
                                    "该插件当前正在启用中，卸载后将从列表中移除，已写入的外部工具配置文件保持不变。"
                                } else {
                                    "该插件当前正在运行，卸载前会等待正在处理的请求完成后再移除。"
                                };
                                ui.column()
                                    .w_fill()
                                    .px(12.0)
                                    .py(8.0)
                                    .rounded(8.0)
                                    .bg(c(p.warn_soft))
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.warn, active_warn);
                                    });
                            }
                        });

                        hairline_h(ui, &p);
                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().clicked() {
                                cancel_clicked = true;
                            }
                            if ui.button("确认卸载").danger().clicked() {
                                confirm_clicked = true;
                            }
                        });
                    });
            });

        if ui.take_key(cpui::Key::Escape) {
            cancel_clicked = true;
        }

        if cancel_clicked {
            if let Some(live) = &mut self.live {
                live.pending_remove = None;
            }
        } else if confirm_clicked {
            let id = model.id.clone();
            let host = model.host;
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

    /// 渲染系统级原生安装/更新权限确认弹窗（双 SHA-256 + 逐项权限变更）。
    pub(super) fn render_approval_modal(&mut self, ui: &mut Ui<'_>, dialog: &ApprovalDialogModel) {
        let p = *self.palette();
        let ver_text = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("安装前权限确认 · v{}", dialog.to_version),
        };
        let scrim = Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 });
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let mut cancel_clicked = false;
        let mut confirm_clicked = false;

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                ui.column()
                    .w(580.0)
                    .max_w(620.0)
                    .p(22.0)
                    .gap(14.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(
                        1.0,
                        c(if dialog.high_risk_amber {
                            p.warn
                        } else {
                            p.border_strong
                        }),
                    )
                    .shadow(blur, oy, shadow_col)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::H1,
                            p.text_primary,
                            format!("{} · {}", dialog.plugin_id, ver_text),
                        );

                        bounded_scroll_box(ui, 420.0).gap(10.0).children(|ui| {
                            tonal_section(ui, &p).p(12.0).gap(6.0).children(|ui| {
                                mono_text(
                                    ui,
                                    p.text_secondary,
                                    format!("来源仓库：{}", dialog.repository),
                                )
                                .truncate();
                                mono_text(
                                    ui,
                                    p.text_secondary,
                                    format!("安装包校验值：{}", dialog.package_sha256),
                                )
                                .truncate();
                                mono_text(
                                    ui,
                                    p.text_secondary,
                                    format!("完整校验值：{}", dialog.new_combined_sha256),
                                )
                                .truncate();
                            });

                            hairline_h(ui, &p);

                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                ui.icon(if dialog.high_risk_amber {
                                    IconName::Warning
                                } else {
                                    IconName::Success
                                })
                                .size(16.0)
                                .text_color(c(if dialog.high_risk_amber { p.warn } else { p.ok }));
                                label(
                                    ui,
                                    type_scale::BODY,
                                    if dialog.high_risk_amber {
                                        p.warn
                                    } else {
                                        p.text_primary
                                    },
                                    dialog.permission_summary(),
                                );
                            });

                            for line in &dialog.permission_diffs {
                                ui.column()
                                    .w_fill()
                                    .px(10.0)
                                    .py(6.0)
                                    .rounded(8.0)
                                    .bg(c(p.warn_soft))
                                    .children(|ui| {
                                        mono_text(
                                            ui,
                                            p.warn,
                                            format!("+ [{}] {}", line.category, line.value),
                                        );
                                    });
                            }
                        });

                        hairline_h(ui, &p);
                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().clicked() {
                                cancel_clicked = true;
                            }
                            if ui.button(dialog.primary_action).primary().clicked() {
                                confirm_clicked = true;
                            }
                        });
                    });
            });

        if ui.take_key(cpui::Key::Escape) {
            cancel_clicked = true;
        }

        if cancel_clicked {
            if let Some(live) = &mut self.live {
                live.approval = None;
            }
        } else if confirm_clicked {
            let dialog_clone = dialog.clone();
            let sha_clone = dialog.new_combined_sha256.clone();
            if let Some(live) = &mut self.live {
                let _ = live.tx.send(Command::ConfirmApply {
                    dialog: dialog_clone,
                    confirmed_sha256: sha_clone,
                });
                live.approval = None;
                live.message = Some("正在安装并启用插件…".into());
            }
        }
    }
}
