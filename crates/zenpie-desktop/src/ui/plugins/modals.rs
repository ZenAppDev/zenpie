//! 原生权限确认弹窗（安装态提供「仅安装」/「安装并启用」，更新态保留「确认并更新」）、卸载二次确认弹窗及声明式密钥添加/编辑弹窗（CPUI 即时模式）。

use std::time::Duration;

use cpui::{Color, Place, Rect, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use zenpie_api::{AddPoolKeyRequest, PoolKeyStatus, UpdatePoolKeyRequest};

use super::plugin_icon_tile;
use super::search::{record_debug_bounds, with_plugins_ui_mut};
use crate::hub;
use crate::plugins::{PluginHost, RemoveConfirmModel, resolve_installed_description};
use crate::session::Command;
use crate::shell::PluginCategory;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, label, mono_text, pointer_on_hover,
    state_layer_hover, tonal_section,
};
use crate::ui::motion::overlay_shadow;
use crate::ui::state::{ApprovalLoadingContext, ApprovalModalState};

/// 密钥弹窗渲染单帧回执。
pub(super) struct SecretModalOutcome {
    pub(super) closed: bool,
    pub(super) notice: Option<String>,
    /// 新增密钥成功时返回对应的 KeyPool 名称（用于立即刷新 UI 描述与按需联动开关）。
    pub(super) added_pool: Option<String>,
    /// 修改密钥成功时也返回对应的 KeyPool 名称以刷新状态视图。
    pub(super) updated_pool: Option<String>,
}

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

    /// 渲染密钥添加/修改弹窗；返回关闭状态、提示文案及成功写入的密钥池名。
    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> SecretModalOutcome {
        if let Some(notice) = self.poll_inflight(ui) {
            let is_edit = self.edit_key_id.is_some();
            return SecretModalOutcome {
                closed: true,
                notice: Some(notice),
                added_pool: (!is_edit).then(|| self.pool.clone()),
                updated_pool: is_edit.then(|| self.pool.clone()),
            };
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

        SecretModalOutcome {
            closed: close_clicked,
            notice: None,
            added_pool: None,
            updated_pool: None,
        }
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

/// 发起插件安装预览弹窗所需的本地上下文参数。
pub(super) struct InstallPreviewSpec {
    pub(super) id: String,
    pub(super) display_name: String,
    pub(super) description: Option<String>,
    pub(super) target_version: Option<String>,
    pub(super) source: Option<String>,
    pub(super) host: PluginHost,
    pub(super) loading_message: Option<String>,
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

                        let remove_icon_svg = self
                            .live
                            .as_ref()
                            .and_then(|l| l.plugin_icon_svg(&model.id))
                            .map(str::to_string);
                        bounded_scroll_box(ui, 360.0).gap(10.0).children(|ui| {
                            tonal_section(ui, &p).p(12.0).children(|ui| {
                                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                                    plugin_icon_tile(
                                        ui,
                                        &p,
                                        remove_icon_svg.as_deref(),
                                        &model.slots,
                                        model.active,
                                    );
                                    ui.column().w_fill().gap(4.0).children(|ui| {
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
                                });
                            });

                            let remove_impact = if model.slots.iter().any(|s| s == "router") {
                                "卸载后将停用并清理该路由插件的独立运行数据；你在「路由与转发」中配置的默认模型、备用路线与别名会安全保留，但多供应商自动故障转移与逻辑路线选路将暂停（直连 provider/model 仍可使用）。随时可在插件市场重新安装恢复。"
                            } else if model.slots.iter().any(|s| s == "protocol") {
                                "卸载后将停用跨协议格式互转能力，同格式请求直连透传不受影响；已保存的格式兼容配置会安全保留，重新安装后即刻恢复。"
                            } else if model.slots.iter().any(|s| s == "mcp") {
                                "卸载后将暂停外部 MCP 服务与扩展工具的统一分发；已登记的远程 MCP 服务清单与加密密钥会安全保留，重新安装后可继续使用。"
                            } else if model.slots.iter().any(|s| s == "skills") {
                                "卸载后将暂停技能库分发与更新；本机已保存的技能文件、全局规则与 AI 工具配置备份会完整保留。"
                            } else {
                                "卸载后会立即停用该插件并清理其安装包与插件独立设置；你已保存的密钥、模型路线、技能库与 AI 工具配置备份会安全保留。"
                            };
                            label(ui, type_scale::BODY, p.text_secondary, remove_impact).w_fill();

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

    /// 立即打开「安装前权限确认」弹窗骨架屏，并向后台异步派发 Stage 0 预览拉取命令。
    pub(super) fn start_install_preview(&mut self, spec: InstallPreviewSpec) {
        let InstallPreviewSpec {
            id,
            display_name,
            description,
            target_version,
            source,
            host,
            loading_message,
        } = spec;
        with_plugins_ui_mut(self, |st| {
            st.approval_checksums_expanded = false;
            st.approval_checksums_key = None;
        });
        let Some(live) = &mut self.live else {
            return;
        };
        live.approval_request_seq = live.approval_request_seq.wrapping_add(1).max(1);
        let request_id = live.approval_request_seq;
        let resolved_name = if display_name.trim().is_empty() {
            id.clone()
        } else {
            display_name
        };
        let resolved_description = description
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty())
            .or_else(|| {
                let fallback = resolve_installed_description(
                    &id,
                    live.local_plugins.as_ref(),
                    live.remote_catalog.as_ref(),
                )
                .trim();
                (!fallback.is_empty()).then(|| fallback.to_string())
            });
        let resolved_version = target_version.filter(|v| !v.trim().is_empty()).or_else(|| {
            live.remote_catalog.as_ref().and_then(|cat| {
                cat.catalog
                    .iter()
                    .find(|item| item.entry.id == id)
                    .map(|item| item.entry.version.clone())
                    .filter(|v| !v.trim().is_empty())
            })
        });
        let msg = loading_message
            .unwrap_or_else(|| format!("正在拉取「{resolved_name}」安装包信息与权限说明…"));
        live.approval = Some(ApprovalModalState::Loading(ApprovalLoadingContext {
            request_id,
            plugin_id: id.clone(),
            display_name: resolved_name,
            description: resolved_description,
            target_version: resolved_version,
            source: source.clone(),
            host,
        }));
        live.message = Some(msg);
        let _ = live.tx.send(Command::PreviewInstall {
            request_id,
            id,
            source,
            host,
        });
    }

    /// 渲染系统级原生安装/更新权限确认弹窗（支持点击即开骨架屏、插件简介、折叠校验值、权限收敛与安装/启用选择）。
    pub(super) fn render_approval_modal(&mut self, ui: &mut Ui<'_>, modal: &ApprovalModalState) {
        let p = *self.palette();
        let scrim = Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 });
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let hover_bg = state_layer_hover(&p, false);
        let mut close_clicked = false;
        let mut toggle_checksums = false;
        let mut apply_enable_choice: Option<bool> = None;
        let mut retry_ctx: Option<ApprovalLoadingContext> = None;

        let mut bounds_modal: Option<Rect> = None;
        let mut bounds_close: Option<Rect> = None;
        let mut bounds_body: Option<(&'static str, Rect)> = None;
        let mut bounds_description: Option<Rect> = None;
        let mut bounds_checksums_toggle: Option<Rect> = None;
        let mut bounds_checksums_body: Option<Rect> = None;
        let mut bounds_cancel: Option<Rect> = None;
        let mut bounds_install_only: Option<Rect> = None;
        let mut bounds_confirm: Option<Rect> = None;
        let mut bounds_retry: Option<Rect> = None;

        let checksums_expanded = match modal {
            ApprovalModalState::Ready(dialog) => {
                let key = format!("{}@{}", dialog.plugin_id, dialog.new_combined_sha256);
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

        let ready_description: Option<String> = match modal {
            ApprovalModalState::Ready(dialog) => {
                let text = self
                    .live
                    .as_ref()
                    .map(|live| {
                        resolve_installed_description(
                            &dialog.plugin_id,
                            live.local_plugins.as_ref(),
                            live.remote_catalog.as_ref(),
                        )
                        .trim()
                        .to_string()
                    })
                    .unwrap_or_default();
                Some(if text.is_empty() {
                    "暂无插件功能简介。".to_string()
                } else {
                    text
                })
            }
            _ => None,
        };

        let border_color = match modal {
            ApprovalModalState::Loading(_) => c(p.border_strong),
            ApprovalModalState::Ready(dialog) => c(if dialog.high_risk_amber {
                p.warn
            } else {
                p.border_strong
            }),
            ApprovalModalState::Failed { .. } => c_alpha(p.error, 0.45),
        };

        let title = match modal {
            ApprovalModalState::Loading(ctx) | ApprovalModalState::Failed { context: ctx, .. } => {
                match &ctx.target_version {
                    Some(ver) if !ver.trim().is_empty() => {
                        format!("{} · 安装前权限确认 · v{ver}", ctx.plugin_id)
                    }
                    _ => format!("{} · 安装前权限确认", ctx.plugin_id),
                }
            }
            ApprovalModalState::Ready(dialog) => {
                let ver_text = match &dialog.from_version {
                    Some(from) => format!("v{from} → v{}", dialog.to_version),
                    None => format!("安装前权限确认 · v{}", dialog.to_version),
                };
                format!("{} · {}", dialog.plugin_id, ver_text)
            }
        };

        let approval_plugin_id = match modal {
            ApprovalModalState::Loading(ctx) | ApprovalModalState::Failed { context: ctx, .. } => {
                ctx.plugin_id.as_str()
            }
            ApprovalModalState::Ready(dialog) => dialog.plugin_id.as_str(),
        };
        let approval_icon_svg = self
            .live
            .as_ref()
            .and_then(|l| l.plugin_icon_svg(approval_plugin_id))
            .map(str::to_string);
        let approval_slots: Vec<String> = self
            .live
            .as_ref()
            .and_then(|l| {
                l.local_plugins
                    .as_ref()
                    .and_then(|lp| lp.installed.iter().find(|r| r.id == approval_plugin_id))
                    .map(|r| r.slots.clone())
                    .or_else(|| {
                        l.remote_catalog.as_ref().and_then(|rc| {
                            rc.catalog
                                .iter()
                                .find(|c| c.entry.id == approval_plugin_id)
                                .map(|c| c.entry.slots.iter().map(|s| s.slot.clone()).collect())
                        })
                    })
            })
            .unwrap_or_default();

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                let (_, modal_resp) = ui
                    .column()
                    .w(580.0)
                    .max_w(620.0)
                    .p(22.0)
                    .gap(14.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, border_color)
                    .shadow(blur, oy, shadow_col)
                    .children_with_response(|ui| {
                        // 顶部标题栏 + 右上角关闭按钮
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                                    plugin_icon_tile(
                                        ui,
                                        &p,
                                        approval_icon_svg.as_deref(),
                                        &approval_slots,
                                        true,
                                    );
                                    label(ui, type_scale::H1, p.text_primary, &title).w_fill();
                                });
                                let close_resp = ui
                                    .button("关闭")
                                    .icon(IconName::Close)
                                    .ghost()
                                    .icon_only()
                                    .tooltip("关闭")
                                    .response();
                                bounds_close = Some(close_resp.rect());
                                if close_resp.clicked() {
                                    close_clicked = true;
                                }
                            });

                        match modal {
                            ApprovalModalState::Loading(ctx) => {
                                let (_, body_resp) = bounded_scroll_box(ui, 420.0)
                                    .gap(10.0)
                                    .children_with_response(|ui| {
                                        // 插件介绍：市场卡片已有简介时立即展示，避免无谓骨架闪烁
                                        if let Some(desc) = &ctx.description {
                                            let (_, desc_resp) = ui
                                                .column()
                                                .w_fill()
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::BODY,
                                                        p.text_secondary,
                                                        desc,
                                                    )
                                                    .w_fill();
                                                });
                                            bounds_description = Some(desc_resp.rect());
                                        } else {
                                            ui.column().w_fill().gap(6.0).children(|ui| {
                                                ui.skeleton().w_fill().h(13.0).rounded(4.0);
                                                ui.skeleton().w(360.0).h(13.0).rounded(4.0);
                                            });
                                        }

                                        // 来源仓库单行骨架（校验值默认折叠，与 Ready 态等高对齐）
                                        tonal_section(ui, &p).p(12.0).children(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .items_center()
                                                .justify_between()
                                                .gap(10.0)
                                                .children(|ui| {
                                                    ui.skeleton().w(340.0).h(13.0).rounded(4.0);
                                                    ui.skeleton().w(14.0).h(14.0).rounded(4.0);
                                                });
                                        });

                                        hairline_h(ui, &p);

                                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                            ui.spinner().size(14.0);
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                format!(
                                                    "正在拉取「{}」安装包信息并核验权限清单…",
                                                    ctx.display_name
                                                ),
                                            );
                                        });

                                        // 权限变更条目骨架占位
                                        for width in [300.0_f32, 220.0_f32] {
                                            ui.column()
                                                .w_fill()
                                                .px(10.0)
                                                .py(8.0)
                                                .rounded(8.0)
                                                .bg(c(p.surface_container))
                                                .children(|ui| {
                                                    ui.skeleton().w(width).h(13.0).rounded(4.0);
                                                });
                                        }
                                    });
                                bounds_body = Some(("approval-modal-loading", body_resp.rect()));

                                hairline_h(ui, &p);
                                ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                    let _ = ui.button("仅安装").outline().disabled(true);
                                    let _ = ui.button("加载中…").primary().disabled(true);
                                });
                            }
                            ApprovalModalState::Ready(dialog) => {
                                let is_first_install = dialog.from_version.is_none();
                                let (_, body_resp) = bounded_scroll_box(ui, 420.0)
                                    .gap(10.0)
                                    .children_with_response(|ui| {
                                        if let Some(desc) = ready_description.as_deref() {
                                            let (_, desc_resp) = ui
                                                .column()
                                                .w_fill()
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::BODY,
                                                        p.text_secondary,
                                                        desc,
                                                    )
                                                    .w_fill();
                                                });
                                            bounds_description = Some(desc_resp.rect());
                                        }

                                        tonal_section(ui, &p).p(12.0).gap(8.0).children(|ui| {
                                            let (_, toggle_resp) = ui
                                                .row()
                                                .w_fill()
                                                .items_center()
                                                .justify_between()
                                                .gap(8.0)
                                                .rounded(6.0)
                                                .hover(|s| s.bg(hover_bg))
                                                .children_with_response(|ui| {
                                                    mono_text(
                                                        ui,
                                                        p.text_secondary,
                                                        format!("来源仓库：{}", dialog.repository),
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
                                            bounds_checksums_toggle = Some(toggle_resp.rect());
                                            if toggle_resp.clicked() {
                                                toggle_checksums = true;
                                            }

                                            if checksums_expanded {
                                                hairline_h(ui, &p);
                                                let (_, ck_resp) = ui
                                                    .column()
                                                    .w_fill()
                                                    .gap(4.0)
                                                    .children_with_response(|ui| {
                                                        mono_text(
                                                            ui,
                                                            p.text_secondary,
                                                            format!(
                                                                "安装包校验值：{}",
                                                                dialog.package_sha256
                                                            ),
                                                        )
                                                        .truncate();
                                                        mono_text(
                                                            ui,
                                                            p.text_secondary,
                                                            format!(
                                                                "完整校验值：{}",
                                                                dialog.new_combined_sha256
                                                            ),
                                                        )
                                                        .truncate();
                                                    });
                                                bounds_checksums_body = Some(ck_resp.rect());
                                            }
                                        });

                                        hairline_h(ui, &p);

                                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                            ui.icon(if dialog.high_risk_amber {
                                                IconName::Warning
                                            } else {
                                                IconName::Success
                                            })
                                            .size(16.0)
                                            .text_color(c(if dialog.high_risk_amber {
                                                p.warn
                                            } else {
                                                p.ok
                                            }));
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
                                                        format!(
                                                            "+ [{}] {}",
                                                            line.category, line.value
                                                        ),
                                                    )
                                                    .w_fill();
                                                });
                                        }
                                    });
                                bounds_body = Some(("approval-modal-ready", body_resp.rect()));

                                hairline_h(ui, &p);
                                ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                    if is_first_install {
                                        let install_only_resp =
                                            ui.button("仅安装").outline().response();
                                        bounds_install_only = Some(install_only_resp.rect());
                                        if install_only_resp.clicked() {
                                            apply_enable_choice = Some(false);
                                        }
                                        let confirm_resp =
                                            ui.button(dialog.primary_action).primary().response();
                                        bounds_confirm = Some(confirm_resp.rect());
                                        if confirm_resp.clicked() {
                                            apply_enable_choice = Some(true);
                                        }
                                    } else {
                                        let cancel_resp = ui.button("取消").ghost().response();
                                        bounds_cancel = Some(cancel_resp.rect());
                                        if cancel_resp.clicked() {
                                            close_clicked = true;
                                        }
                                        let confirm_resp =
                                            ui.button(dialog.primary_action).primary().response();
                                        bounds_confirm = Some(confirm_resp.rect());
                                        if confirm_resp.clicked() {
                                            apply_enable_choice = Some(false);
                                        }
                                    }
                                });
                            }
                            ApprovalModalState::Failed { context, error } => {
                                let (_, body_resp) = bounded_scroll_box(ui, 420.0)
                                    .gap(10.0)
                                    .children_with_response(|ui| {
                                        ui.column()
                                            .w_fill()
                                            .p(12.0)
                                            .gap(6.0)
                                            .rounded(8.0)
                                            .bg(c(p.error_soft))
                                            .children(|ui| {
                                                ui.row().w_fill().items_center().gap(8.0).children(
                                                    |ui| {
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
                                                        );
                                                    },
                                                );
                                                label(ui, type_scale::SUB, p.error, error);
                                            });
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "请检查网络连接或插件来源仓库可访问性后重试。",
                                        );
                                    });
                                bounds_body = Some(("approval-modal-failed", body_resp.rect()));

                                hairline_h(ui, &p);
                                ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                    let cancel_resp = ui.button("关闭").ghost().response();
                                    bounds_cancel = Some(cancel_resp.rect());
                                    if cancel_resp.clicked() {
                                        close_clicked = true;
                                    }
                                    let retry_resp = ui.button("重试").primary().response();
                                    bounds_retry = Some(retry_resp.rect());
                                    if retry_resp.clicked() {
                                        retry_ctx = Some(context.clone());
                                    }
                                });
                            }
                        }
                    });
                bounds_modal = Some(modal_resp.rect());
            });

        if let Some(rect) = bounds_modal {
            record_debug_bounds(self, "approval-modal", rect);
        }
        if let Some(rect) = bounds_close {
            record_debug_bounds(self, "approval-modal-close", rect);
        }
        if let Some((selector, rect)) = bounds_body {
            record_debug_bounds(self, selector, rect);
        }
        if let Some(rect) = bounds_description {
            record_debug_bounds(self, "approval-modal-description", rect);
        }
        if let Some(rect) = bounds_checksums_toggle {
            record_debug_bounds(self, "approval-modal-checksums-toggle", rect);
        }
        if let Some(rect) = bounds_checksums_body {
            record_debug_bounds(self, "approval-modal-checksums-body", rect);
        }
        if let Some(rect) = bounds_cancel {
            record_debug_bounds(self, "approval-modal-cancel", rect);
        }
        if let Some(rect) = bounds_install_only {
            record_debug_bounds(self, "approval-modal-install-only", rect);
        }
        if let Some(rect) = bounds_confirm {
            record_debug_bounds(self, "approval-modal-confirm", rect);
        }
        if let Some(rect) = bounds_retry {
            record_debug_bounds(self, "approval-modal-retry", rect);
        }

        if toggle_checksums {
            with_plugins_ui_mut(self, |st| {
                st.approval_checksums_expanded = !st.approval_checksums_expanded;
            });
        }

        if ui.take_key(cpui::Key::Escape) {
            close_clicked = true;
        }

        if close_clicked {
            with_plugins_ui_mut(self, |st| {
                st.approval_checksums_expanded = false;
                st.approval_checksums_key = None;
            });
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
            && let ApprovalModalState::Ready(dialog) = modal
        {
            let dialog_clone = dialog.clone();
            let sha_clone = dialog.new_combined_sha256.clone();
            let is_first_install = dialog.from_version.is_none();
            with_plugins_ui_mut(self, |st| {
                st.approval_checksums_expanded = false;
                st.approval_checksums_key = None;
            });
            if let Some(live) = &mut self.live {
                let _ = live.tx.send(Command::ConfirmApply {
                    dialog: dialog_clone,
                    confirmed_sha256: sha_clone,
                    enable_after_install,
                });
                live.approval = None;
                live.message = Some(if !is_first_install {
                    "正在更新插件…".into()
                } else if enable_after_install {
                    "正在安装并启用插件…".into()
                } else {
                    "正在安装插件…".into()
                });
            }
        }
    }
}
