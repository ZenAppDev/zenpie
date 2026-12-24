use crate::ui::components::ContainerDynExt;
use std::collections::BTreeSet;

use cpui::Ui;
use zenpie_x::ota::UpdateChannel;

use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, modal_footer_bar, modal_header_bar, modal_window_sized, scroll_column,
};
use crate::ui::motion::modal_progress;

const RECOMMENDED_PLUGINS: &[(&str, &str, &str)] = &[
    (
        "tools-git-sync",
        "GitHub 私有仓库同步",
        "把配置、规则与加密密钥同步到你的 GitHub 私有仓库，多设备共享。",
    ),
    (
        "observer-usage",
        "用量记录与上下文分析",
        "记录请求历史、Token 消耗与费用，点亮「用量与额度」页面。",
    ),
    (
        "tools-model-catalog",
        "模型目录与能力元数据",
        "提供模型上下文、能力与价格等元数据，用于模型列表与智能选路。",
    ),
];

pub(in crate::ui) fn default_oobe_selection() -> BTreeSet<String> {
    RECOMMENDED_PLUGINS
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
        if !visible || shown <= 0.01 {
            return;
        }
        let p = *self.palette();
        let installed: Vec<bool> = RECOMMENDED_PLUGINS
            .iter()
            .map(|&(id, _, _)| {
                self.live
                    .as_ref()
                    .and_then(|l| l.local_plugins.as_ref())
                    .is_some_and(|snap| snap.installed.iter().any(|row| row.id == id))
            })
            .collect();
        let mut selected = self.oobe_selected.clone();
        let mut auto_update = self.oobe_auto_update;
        let mut autostart = self.oobe_autostart;
        let (mut skip_clicked, mut confirm_clicked) = (false, false);

        let _ = modal_window_sized(ui, &p, 620.0, 620.0, shown, false, |ui| {
            if modal_header_bar(
                ui,
                &p,
                "欢迎使用 ZenPie",
                Some("挑选预装的核心插件与启动选项，可随时在设置或「插件管理」中调整"),
            )
            .clicked()
            {
                skip_clicked = true;
            }

            scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
                ui.column().w_fill().gap(8.0).show(|ui| {
                    for (&(id, name, summary), &is_installed) in
                        RECOMMENDED_PLUGINS.iter().zip(&installed)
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
                        let has_pending = RECOMMENDED_PLUGINS
                            .iter()
                            .zip(&installed)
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
        let ids: Vec<String> = RECOMMENDED_PLUGINS
            .iter()
            .zip(&installed)
            .filter(|&(&(id, _, _), &inst)| {
                confirm_clicked && !inst && self.oobe_selected.contains(id)
            })
            .map(|(&(id, _, _), _)| id.to_string())
            .collect();
        if let Some(live) = &mut self.live {
            live.prefs.oobe_completed = true;
        }
        self.persist_prefs();
        if confirm_clicked && let Some(live) = &mut self.live {
            let mut next = live
                .ota
                .as_ref()
                .map(|o| o.prefs.clone())
                .unwrap_or_default();
            let on = self.oobe_auto_update;
            next.auto_check = on;
            next.auto_download = on;
            next.auto_apply_when_idle = on;
            next.auto_update_plugins = on;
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
