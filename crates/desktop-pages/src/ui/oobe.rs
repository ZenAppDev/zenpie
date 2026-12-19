use std::collections::BTreeSet;

use cpui::{Place, Ui};
use cpui_icons::IconName;
use zenpie_x::ota::UpdateChannel;

use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, c_alpha, label};
use crate::ui::motion::{modal_scrim, overlay_shadow, slide_over_progress};

pub(in crate::ui) struct RecommendedPlugin {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
}

pub(in crate::ui) const RECOMMENDED_PLUGINS: &[RecommendedPlugin] = &[
    RecommendedPlugin {
        id: "tools-git-sync",
        name: "GitHub 私有仓库同步",
        summary: "把配置、规则与加密密钥同步到你的 GitHub 私有仓库，多设备共享。",
    },
    RecommendedPlugin {
        id: "observer-usage",
        name: "用量记录与上下文分析",
        summary: "记录请求历史、Token 消耗与费用，点亮「用量与额度」页面。",
    },
    RecommendedPlugin {
        id: "tools-model-catalog",
        name: "模型目录与能力元数据",
        summary: "提供模型上下文、能力与价格等元数据，用于模型列表与智能选路。",
    },
];

pub(in crate::ui) fn default_oobe_selection() -> BTreeSet<String> {
    RECOMMENDED_PLUGINS
        .iter()
        .map(|p| p.id.to_string())
        .collect()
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

    fn plugin_installed(&self, id: &str) -> bool {
        self.live
            .as_ref()
            .and_then(|l| l.local_plugins.as_ref())
            .is_some_and(|snap| snap.installed.iter().any(|row| row.id == id))
    }

    pub(in crate::ui) fn oobe_overlay(&mut self, ui: &mut Ui<'_>) {
        let shown = slide_over_progress(ui, "oobe-shown", self.oobe_visible(), self.reduce_motion);
        if !self.oobe_visible() || shown <= 0.01 {
            return;
        }
        let p = *self.palette();
        let scrim = modal_scrim(&p, shown);
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let installed: Vec<bool> = RECOMMENDED_PLUGINS
            .iter()
            .map(|plugin| self.plugin_installed(plugin.id))
            .collect();
        let mut selected = self.oobe_selected.clone();
        let mut auto_update = self.oobe_auto_update;
        let mut autostart = self.oobe_autostart;
        let mut skip_clicked = false;
        let mut confirm_clicked = false;

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                ui.column()
                    .w(620.0)
                    .max_w(660.0)
                    .p(24.0)
                    .gap(14.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, c_alpha(p.hairline, 0.9))
                    .shadow(blur, oy, shadow_col)
                    .offset(0.0, 8.0 * (1.0 - shown))
                    .opacity(shown)
                    .children(|ui| {
                        ui.row().items_center().gap(10.0).children(|ui| {
                            ui.icon(IconName::Modules)
                                .size(22.0)
                                .text_color(c(p.accent));
                            label(ui, type_scale::H1, p.text_primary, "欢迎使用 ZenPie");
                        });
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_secondary,
                            "统一管理模型供应商、AI 工具与密钥。先挑选要预装的核心插件与启动选项，默认已勾选常用项，可随时在设置或「插件管理」中调整。",
                        )
                        .w_fill();

                        ui.column().w_fill().gap(8.0).children(|ui| {
                            for (plugin, is_installed) in
                                RECOMMENDED_PLUGINS.iter().zip(installed.iter())
                            {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .p(12.0)
                                    .rounded(size::CARD_RADIUS)
                                    .bg(c(p.surface_container))
                                    .border(1.0, c_alpha(p.hairline, 0.7))
                                    .children(|ui| {
                                        if *is_installed {
                                            ui.column().w_fill().min_w(0.0).gap(3.0).children(
                                                |ui| {
                                                    label(
                                                        ui,
                                                        type_scale::GROUP,
                                                        p.text_primary,
                                                        plugin.name,
                                                    );
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        plugin.summary,
                                                    )
                                                    .w_fill();
                                                },
                                            );
                                            label(ui, type_scale::SUB, p.ok, "已安装");
                                        } else {
                                            let mut checked = selected.contains(plugin.id);
                                            ui.column()
                                                .w_fill()
                                                .min_w(0.0)
                                                .gap(3.0)
                                                .children(|ui| {
                                                    if ui.checkbox(&mut checked, plugin.name)
                                                        .changed()
                                                    {
                                                        if checked {
                                                            selected.insert(plugin.id.to_string());
                                                        } else {
                                                            selected.remove(plugin.id);
                                                        }
                                                    }
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        plugin.summary,
                                                    )
                                                    .w_fill();
                                                });
                                        }
                                    });
                            }
                        });

                        ui.column().w_fill().gap(8.0).children(|ui| {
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
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .gap(12.0)
                                    .p(12.0)
                                    .rounded(size::CARD_RADIUS)
                                    .bg(c(p.surface_container))
                                    .border(1.0, c_alpha(p.hairline, 0.7))
                                    .children(|ui| {
                                        ui.column()
                                            .w_fill()
                                            .min_w(0.0)
                                            .gap(3.0)
                                            .children(|ui| {
                                                ui.checkbox(checked, title);
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    summary,
                                                )
                                                .w_fill();
                                            });
                                    });
                            }
                        });

                        ui.row().w_fill().justify_between().items_center().children(|ui| {
                            if ui.button("跳过").ghost().clicked() {
                                skip_clicked = true;
                            }
                            let pending: Vec<String> = RECOMMENDED_PLUGINS
                                .iter()
                                .zip(installed.iter())
                                .filter(|(plugin, is_installed)| {
                                    !**is_installed && selected.contains(plugin.id)
                                })
                                .map(|(plugin, _)| plugin.id.to_string())
                                .collect();
                            let label_text = if pending.is_empty() {
                                "开始使用"
                            } else {
                                "安装并开始使用"
                            };
                            if ui.button(label_text).primary().clicked() {
                                confirm_clicked = true;
                            }
                        });
                    });
            });

        self.oobe_selected = selected;
        self.oobe_auto_update = auto_update;
        self.oobe_autostart = autostart;
        if skip_clicked || confirm_clicked {
            let ids: Vec<String> = RECOMMENDED_PLUGINS
                .iter()
                .zip(installed.iter())
                .filter(|(plugin, is_installed)| {
                    confirm_clicked && !**is_installed && self.oobe_selected.contains(plugin.id)
                })
                .map(|(plugin, _)| plugin.id.to_string())
                .collect();
            if let Some(live) = &mut self.live {
                live.prefs.oobe_completed = true;
            }
            self.persist_prefs();
            if confirm_clicked && let Some(live) = &mut self.live {
                let mut next = live
                    .ota
                    .as_ref()
                    .map(|ota| ota.prefs.clone())
                    .unwrap_or_default();
                if self.oobe_auto_update {
                    next.auto_check = true;
                    next.auto_download = true;
                    next.auto_apply_when_idle = true;
                    next.channel = UpdateChannel::Prerelease;
                } else {
                    next.auto_check = false;
                    next.auto_download = false;
                    next.auto_apply_when_idle = false;
                    next.channel = UpdateChannel::Stable;
                }
                next.auto_update_plugins = self.oobe_auto_update;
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
}
