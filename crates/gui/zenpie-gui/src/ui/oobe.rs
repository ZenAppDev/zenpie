use crate::ui::components::ContainerDynExt;
use std::collections::BTreeSet;

use crate::model::util::UpdateChannel;
use cpui::Ui;

use crate::model::session::Command;
use crate::model::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, modal_footer_bar, modal_header_bar, modal_window_sized, scroll_column,
};
use crate::ui::motion::modal_progress;

const CORE_REQUIRED_PLUGINS: &[(&str, &str, &str)] = &[
    (
        "protocol-bridge",
        "跨协议转换引擎",
        "在 OpenAI / Anthropic / Gemini 协议之间自动转换，保留思考签名与工具调用链。",
    ),
    (
        "router-core",
        "智能路由引擎",
        "多供应商主备容灾、负载均衡、模型别名与同名模型自动组网。",
    ),
    (
        "observer-usage",
        "用量记录与上下文分析",
        "自动记录请求历史、Token 消耗、缓存效率与费用估算。",
    ),
    (
        "tools-model-catalog",
        "模型目录与能力元数据",
        "同步 models.dev 供应商模板、模型上下文窗口、推理与价格元数据。",
    ),
    (
        "mcp-hub",
        "MCP 工具中心",
        "统一接入与管理本地及远程 MCP 工具服务器。",
    ),
    (
        "skills-hub",
        "技能中心",
        "集中管理可复用的 Agent 技能与提示词扩展。",
    ),
];

const OPTIONAL_PLUGINS: &[(&str, &str, &str)] = &[(
    "tools-git-sync",
    "GitHub 私有仓库同步",
    "把配置、规则与加密密钥同步到你的 GitHub 私有仓库，多设备共享。",
)];

pub(in crate::ui) fn default_oobe_selection() -> BTreeSet<String> {
    OPTIONAL_PLUGINS
        .iter()
        .map(|&(id, _, _)| id.to_string())
        .collect()
}

#[inline(never)]
fn option_card(ui: &mut Ui<'_>, p: &Palette, body: &mut dyn FnMut(&mut Ui<'_>)) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .gap(12.0)
        .p(12.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container))
        .border(1.0, c_alpha(p.hairline, 0.7))
        .show(|ui| body(ui));
}

impl ShellView {
    pub(in crate::ui) fn oobe_visible(&self) -> bool {
        self.live.as_ref().is_some_and(|live| {
            let has_plugins = live
                .local_plugins
                .as_ref()
                .is_some_and(|snap| !snap.installed.is_empty());
            live.snapshot_loaded && !live.prefs.oobe_completed && !has_plugins
        })
    }

    pub(in crate::ui) fn oobe_overlay(&mut self, ui: &mut Ui<'_>) {
        let visible = self.oobe_visible();
        let shown = modal_progress(ui, "oobe-shown", visible, self.reduce_motion);
        if shown <= 0.01 {
            return;
        }
        let p = *self.palette();
        let is_installed_id = |id: &str| {
            self.live
                .as_ref()
                .and_then(|l| l.local_plugins.as_ref())
                .is_some_and(|snap| snap.installed.iter().any(|row| row.id == id))
        };
        let core_installed: Vec<bool> = CORE_REQUIRED_PLUGINS
            .iter()
            .map(|&(id, _, _)| is_installed_id(id))
            .collect();
        let optional_installed: Vec<bool> = OPTIONAL_PLUGINS
            .iter()
            .map(|&(id, _, _)| is_installed_id(id))
            .collect();
        let mut selected = self.oobe_selected.clone();
        let mut auto_update = self.oobe_auto_update;
        let mut autostart = self.oobe_autostart;
        let (mut skip_clicked, mut confirm_clicked) = (false, false);

        let _ = modal_window_sized(ui, &p, 640.0, 680.0, shown, false, |ui| {
            if modal_header_bar(
                ui,
                &p,
                "欢迎使用 ZenPie",
                Some("以下核心插件默认开箱预装，按需挑选扩展与启动选项"),
            )
            .clicked()
            {
                skip_clicked = true;
            }

            scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
                ui.column().w_fill().gap(8.0).show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "核心能力（开箱必装）");
                    for (&(_, name, summary), &is_installed) in
                        CORE_REQUIRED_PLUGINS.iter().zip(&core_installed)
                    {
                        option_card(ui, &p, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, name);
                                label(ui, type_scale::SUB, p.text_secondary, summary).w_fill();
                            });
                            label(
                                ui,
                                type_scale::CAPTION,
                                if is_installed { p.ok } else { p.accent_text() },
                                if is_installed { "已安装" } else { "默认包含" },
                            );
                        });
                    }
                });

                ui.column().w_fill().gap(8.0).show(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "可选扩展");
                    for (&(id, name, summary), &is_installed) in
                        OPTIONAL_PLUGINS.iter().zip(&optional_installed)
                    {
                        option_card(ui, &p, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                                if is_installed {
                                    label(ui, type_scale::GROUP, p.text_primary, name);
                                } else {
                                    let mut checked = selected.contains(id);
                                    if ui.checkbox(&mut checked, name).changed() {
                                        if checked {
                                            selected.insert(id.to_string());
                                        } else {
                                            selected.remove(id);
                                        }
                                    }
                                }
                                label(ui, type_scale::SUB, p.text_secondary, summary).w_fill();
                            });
                            if is_installed {
                                label(ui, type_scale::SUB, p.ok, "已安装");
                            }
                        });
                    }
                });

                ui.column().w_fill().gap(8.0).show(|ui| {
                    for (title, summary, checked) in [
                        (
                            "自动更新（含测试版）",
                            "启动与每日自动检查应用与插件更新，空闲时自动安装重启，并接收预发布测试版。",
                            &mut auto_update,
                        ),
                        (
                            "开机自动启动",
                            "登录系统后在后台启动 ZenPie 并保持本地服务可用。",
                            &mut autostart,
                        ),
                    ] {
                        option_card(ui, &p, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                                ui.checkbox(checked, title);
                                label(ui, type_scale::SUB, p.text_secondary, summary).w_fill();
                            });
                        });
                    }
                });
            });

            modal_footer_bar(ui, &p, |ui| {
                ui.row()
                    .w_fill()
                    .justify_between()
                    .items_center()
                    .show(|ui| {
                        skip_clicked |= ui.button("跳过").ghost().clicked();
                        let has_pending = core_installed.iter().any(|&inst| !inst)
                            || OPTIONAL_PLUGINS
                                .iter()
                                .zip(&optional_installed)
                                .any(|(&(id, _, _), &inst)| !inst && selected.contains(id));
                        let cta = if has_pending {
                            "安装并开始使用"
                        } else {
                            "开始使用"
                        };
                        confirm_clicked |= ui.button(cta).primary().clicked();
                    });
            });
        });

        self.oobe_selected = selected;
        self.oobe_auto_update = auto_update;
        self.oobe_autostart = autostart;
        if !(skip_clicked || confirm_clicked) {
            return;
        }
        let mut ids: Vec<String> = Vec::new();
        if confirm_clicked {
            for (&(id, _, _), &inst) in CORE_REQUIRED_PLUGINS.iter().zip(&core_installed) {
                if !inst {
                    ids.push(id.to_string());
                }
            }
            for (&(id, _, _), &inst) in OPTIONAL_PLUGINS.iter().zip(&optional_installed) {
                if !inst && self.oobe_selected.contains(id) {
                    ids.push(id.to_string());
                }
            }
        }
        if let Some(live) = &mut self.live {
            live.prefs.oobe_completed = true;
        }
        self.persist_prefs();
        if confirm_clicked && let Some(live) = &mut self.live {
            let mut next = live
                .gui_ota
                .as_ref()
                .or(live.gateway_ota.as_ref())
                .map(|o| o.prefs.clone())
                .unwrap_or_default();
            let on = self.oobe_auto_update;
            next.auto_check = on;
            next.auto_download = on;
            next.auto_apply_when_idle = on;
            next.auto_update_plugins = on;
            next.auto_update_skills = on;
            next.channel = if on {
                UpdateChannel::Prerelease
            } else {
                UpdateChannel::Stable
            };
            let _ = live.tx.send(Command::SetUpdatePrefs(next));
            if live.autostart != self.oobe_autostart {
                live.autostart = self.oobe_autostart;
                let _ = live.tx.send(Command::SetAutostart(self.oobe_autostart));
            }
        }
        if !ids.is_empty()
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::InstallRecommendedPlugins { ids });
        }
    }
}
