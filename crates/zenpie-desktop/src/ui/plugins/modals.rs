//! 原生权限确认弹窗（保留 `"确认并安装"` / `"确认并更新"`）与卸载二次确认弹窗。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;

use crate::plugins::{ApprovalDialogModel, PluginHost, RemoveConfirmModel};
use crate::session::Command;
use crate::shell::PluginCategory;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, hairline_h, mono, text, tonal_section};

impl ShellView {
    #[inline(never)]
    pub(super) fn remove_confirm_modal(
        &self,
        model: &RemoveConfirmModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let id = model.id.clone();
        let host = model.host;
        let display_name = if model.name.trim().is_empty() {
            model.id.clone()
        } else {
            model.name.clone()
        };

        let mut body = div()
            .id("remove-plugin-modal-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_y_scroll()
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{display_name}  v{}", model.version),
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "分类：{} · 运行环境：{} · ID：{}",
                            PluginCategory::slot_label(&model.slots),
                            model.host.label(),
                            model.id
                        ),
                    )),
            )
            .child(
                text(
                    type_scale::BODY,
                    p.text_secondary,
                    "卸载后会立即停用该插件并清理安装文件；你已保存的密钥、技能库与 AI 工具配置备份会安全保留。",
                )
                .flex_shrink_0(),
            );

        if model.active {
            let active_warn = if model.host == PluginHost::Local {
                "该插件当前正在启用中，卸载后将从列表中移除，已写入的外部工具配置文件保持不变。"
            } else {
                "该插件当前正在运行，卸载前会等待正在处理的请求完成后再移除。"
            };
            body = body.child(
                div()
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn_soft))
                    .child(text(type_scale::SUB, p.warn, active_warn)),
            );
        }

        let card = div()
            .occlude()
            .w(px(500.))
            .max_w(px(540.))
            .max_h_full()
            .overflow_hidden()
            .p(px(22.))
            .rounded(px(size::SHEET_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.error).opacity(0.45))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(18.))
                            .text_color(c(p.error)),
                    )
                    .child(text(type_scale::H1, p.text_primary, "确认卸载插件")),
            )
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("remove-plugin-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.pending_remove = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("remove-plugin-confirm")
                            .label("确认卸载")
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemovePlugin {
                                        id: id.clone(),
                                        host,
                                    });
                                    live.pending_remove = None;
                                    live.message = Some(format!("正在卸载插件 {id}…"));
                                }
                                if this.inspected_plugin_id.borrow().as_deref() == Some(id.as_str())
                                {
                                    this.clear_plugin_inspector();
                                }
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
            .p(px(24.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.56 } else { 0.35 }))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    #[inline(never)]
    pub(super) fn approval_modal(
        &self,
        dialog: &ApprovalDialogModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let ver_text = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("安装前权限确认 · v{}", dialog.to_version),
        };
        let dialog_clone = dialog.clone();
        let sha_clone = dialog.new_combined_sha256.clone();

        let mut body = div()
            .id("approval-modal-scroll")
            .flex_1()
            .min_h_0()
            .max_h(px(420.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_y_scroll()
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        mono(
                            p.text_secondary,
                            format!("来源仓库：{}", dialog.repository),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("安装包校验值：{}", dialog.package_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("完整校验值：{}", dialog.new_combined_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(if dialog.high_risk_amber {
                            IconName::TriangleAlert
                        } else {
                            IconName::CircleCheck
                        })
                        .size(px(16.))
                        .text_color(c(if dialog.high_risk_amber { p.warn } else { p.ok })),
                    )
                    .child(text(
                        type_scale::BODY,
                        if dialog.high_risk_amber {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        dialog.permission_summary(),
                    )),
            );

        for line in &dialog.permission_diffs {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(c(p.warn_soft))
                    .child(mono(
                        p.warn,
                        format!("+ [{}] {}", line.category, line.value),
                        cx,
                    )),
            );
        }

        let card = div()
            .occlude()
            .w(px(580.))
            .max_w(px(620.))
            .max_h_full()
            .overflow_hidden()
            .p(px(22.))
            .rounded(px(size::SHEET_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(if dialog.high_risk_amber {
                p.warn
            } else {
                p.border_strong
            }))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::H1,
                        p.text_primary,
                        format!("{} · {}", dialog.plugin_id, ver_text),
                    )),
            )
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("approval-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.approval = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("approval-confirm")
                            .label(dialog.primary_action)
                            .primary()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ConfirmApply {
                                        dialog: dialog_clone.clone(),
                                        confirmed_sha256: sha_clone.clone(),
                                    });
                                    live.approval = None;
                                    live.message = Some("正在安装并启用插件…".into());
                                }
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
            .p(px(24.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.56 } else { 0.35 }))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}
