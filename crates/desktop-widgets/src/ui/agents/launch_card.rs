//! Restrained graphite Shell wrapper status & one-click launch command card shown below the
//! model config subcard inside `AI 工具 → 工具配置 → 模型配置`.
//!
//! Plain Chinese copy per `PRODUCT.md`; never renders plaintext API keys in visible labels.

use cpui::Ui;
use cpui_icons::IconName;

use super::AgentUiAction;
#[cfg(any(test, feature = "test-probes"))]
use super::LAST_AGENTS_PROBE;
use super::detail::DetailTabCtx;
use crate::agent_sync::AgentOwnershipMode;
use crate::pages::Status;
use crate::tokens::type_scale;
use crate::ui::components::{c, c_alpha, label, mono_chip, status_pill, weight};

/// Render the Shell wrapper status & one-click "复制启动命令" card below the model config card
/// when the agent declares `launch`, is managed (`mode != Private`), and has `sync_models == true`.
pub fn render_launch_card(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let row = ctx.row;
    if row.policy.mode == AgentOwnershipMode::Private || !row.policy.sync_models {
        return;
    }
    let Some(status) = row.launch_status.as_ref() else {
        return;
    };

    let p = ctx.p;
    let binary = if status.binary.trim().is_empty() {
        status.agent_id.as_str()
    } else {
        status.binary.as_str()
    };

    let (pill_status, pill_text, description) = if !status.drifted_profiles.is_empty() {
        (
            Status::Warn,
            "已手改",
            format!(
                "检测到 {} 中的受管启动项被手动修改，已暂停自动覆盖；已打开的终端仍可复制启动命令。",
                status.drifted_profiles.join("、")
            ),
        )
    } else if status.is_active() {
        (
            Status::Ok,
            "已生效",
            format!("新开终端直接运行 {binary} 即可自动接入 ZenPie；已打开的终端可复制启动命令。"),
        )
    } else if !status.capability_granted {
        (
            Status::Warn,
            "需确认权限",
            "该插件尚未获得终端自动启动权限，请先在「插件管理」确认权限后再同步。".to_string(),
        )
    } else {
        (
            Status::Warn,
            "待同步",
            format!(
                "点击右上角「预览变更」并确认写入后，新开终端运行 {binary} 即可自动接入 ZenPie。"
            ),
        )
    };

    let (_, card_resp) = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .px(22.0)
        .py(16.0)
        .gap(10.0)
        .rounded(12.0)
        .bg(ctx.sub_card_bg)
        .border(1.0, ctx.sub_card_border)
        .children_with_response(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(220.0)
                        .items_center()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row()
                                .size(36.0, 36.0)
                                .rounded(10.0)
                                .bg(c_alpha(
                                    p.primary_container(),
                                    if p.is_dark() { 0.52 } else { 0.72 },
                                ))
                                .center()
                                .children(|ui| {
                                    ui.icon(IconName::Terminal)
                                        .size(18.0)
                                        .text_color(c(p.accent_text()));
                                });
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                ui.row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "终端自动启动",
                                        )
                                        .font_weight(weight(600));
                                        status_pill(ui, p, pill_status, pill_text);
                                        if !status.installed_profiles.is_empty() {
                                            ui.row()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(6.0)
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        p.text_tertiary(),
                                                        "已写入配置",
                                                    );
                                                    for profile in &status.installed_profiles {
                                                        mono_chip(ui, p, profile);
                                                    }
                                                });
                                        }
                                    });
                                label(ui, type_scale::CAPTION, p.text_secondary, &description)
                                    .w_fill();
                            });
                        });

                    if ui
                        .button("复制启动命令")
                        .icon(IconName::Copy)
                        .outline()
                        .disabled(!ctx.is_local || !status.launcher_active)
                        .tooltip(if !ctx.is_local {
                            "远程工作区暂不支持复制本机启动命令"
                        } else if !status.launcher_active {
                            "请先完成同步并写入终端启动配置后再复制"
                        } else {
                            "复制通过 zenpie 代理启动的终端命令（不含明文密钥，自动读取最新配置与模型）"
                        })
                        .clicked()
                    {
                        actions.push(AgentUiAction::CopyLaunchCommand {
                            plugin_id: row.plugin_id.clone(),
                        });
                    }
                });
        });

    #[cfg(any(test, feature = "test-probes"))]
    LAST_AGENTS_PROBE.with(|slot| {
        slot.borrow_mut().launch_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(any(test, feature = "test-probes")))]
    let _ = card_resp;
}
