//! 设置 -> 常规与托盘（开机自启、托盘行为、联网搜索、Windows 快捷方式与本机服务控制）。
//!
//! 本地存储空间已迁入「设置 → 日志与存储」（`ui/usage/logs.rs`），软件更新已迁入「设置 → 关于」（`ui/settings/about.rs`）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::WebSearchMode;

#[cfg(target_os = "windows")]
use super::truncating_mono_chip;
use super::{web_search_index_to_mode, web_search_mode_description, web_search_mode_to_index};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    dot, hairline_h, label, section_heading, segmented_control, status_pill, tonal_section,
};

impl ShellView {
    /// 启动与托盘行为卡片（开机自启 + 关闭主窗口时最小化到托盘）。
    pub(super) fn settings_startup_tray_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let safe_mode = live.overview.as_ref().is_some_and(|o| o.status.safe_mode);
        let mut autostart = live.autostart;
        let mut close_to_tray = self.close_to_tray();
        let mut autostart_changed = false;
        let mut tray_changed = false;

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::Settings, "启动与托盘行为", |_| {});

            if safe_mode {
                self.settings_safe_mode_banner(ui);
            }

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "开机自动启动");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "开机后自动启动本地服务并最小化到系统托盘",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut autostart, "").changed() {
                        autostart_changed = true;
                    }
                });

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            "关闭主窗口时最小化到托盘",
                        );
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "保持本地服务在后台运行，可随时从系统托盘图标重新打开主窗口",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut close_to_tray, "").changed() {
                        tray_changed = true;
                    }
                });
        });

        if autostart_changed && let Some(live) = &mut self.live {
            live.autostart = autostart;
            let _ = live.tx.send(Command::SetAutostart(autostart));
        }
        if tray_changed {
            self.set_close_to_tray(close_to_tray);
        }
    }

    /// 联网搜索默认策略卡片（自动 / 仅模型自带 / 使用搜索工具 / 关闭）。
    pub(super) fn settings_websearch_mode_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let mode = live.web_search_policy.mode;
        let active_idx = web_search_mode_to_index(mode);
        let needs_mcp_hint =
            !live.mcp_enabled && matches!(mode, WebSearchMode::Auto | WebSearchMode::Emulate);

        let mut picked_mode: Option<WebSearchMode> = None;
        let mut goto_mcp_market = false;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Globe, "联网搜索", |_| {});

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "默认搜索方式");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            web_search_mode_description(mode),
                        )
                        .w_fill();
                    });
                    if let Some(idx) = segmented_control(
                        ui,
                        &p,
                        &["自动", "仅使用模型自带搜索", "使用搜索工具", "关闭"],
                        active_idx,
                    ) {
                        picked_mode = Some(web_search_index_to_mode(idx));
                    }
                });

            if needs_mcp_hint {
                hairline_h(ui, &p);
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(200.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                dot(ui, &p, Status::Idle);
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "尚未启用 MCPs 组件；如需在不支持自带搜索的模型上调用联网搜索，请先前往「插件管理」启用 MCPs 并配置「联网搜索」插件。",
                                )
                                .w_fill();
                            });
                        if ui.button("前往插件管理").ghost().clicked() {
                            goto_mcp_market = true;
                        }
                    });
            }
        });

        if let Some(next_mode) = picked_mode
            && let Some(live) = &mut self.live
            && live.web_search_policy.mode != next_mode
        {
            live.web_search_policy.mode = next_mode;
            let _ = live.tx.send(Command::SetWebSearchMode(next_mode));
        }
        if goto_mcp_market {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
        }
    }

    /// Windows 安装目录与桌面/开始菜单快捷方式状态卡片。
    #[cfg(target_os = "windows")]
    pub(super) fn settings_windows_install_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let info = &live.install_info;
        let install_dir = if info.bin_dir.as_os_str().is_empty() {
            "~/.zenpie/bin/".to_string()
        } else {
            info.bin_dir.display().to_string()
        };
        let (mode_st, mode_label) = if info.portable_override {
            (Status::Warn, "便携模式")
        } else if info.running_from_install_dir {
            (Status::Ok, "已从安装目录运行")
        } else if info.installed_exe_exists {
            (Status::Ok, "已安装到本地目录")
        } else {
            (Status::Idle, "未安装到默认目录")
        };
        let desktop_ok = info.desktop_shortcut_exists;
        let start_menu_ok = info.start_menu_shortcut_exists;
        let mut recreate_clicked = false;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(
                ui,
                &p,
                IconName::HardDrive,
                "Windows 安装与快捷方式",
                |ui| {
                    status_pill(ui, &p, mode_st, mode_label);
                },
            );

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "程序安装目录");
                    truncating_mono_chip(ui, &p, &install_dir);
                });

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "快捷方式状态");
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(16.0)
                        .children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                dot(ui, &p, if desktop_ok { Status::Ok } else { Status::Idle });
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_primary,
                                    if desktop_ok {
                                        "桌面快捷方式：已创建"
                                    } else {
                                        "桌面快捷方式：未找到"
                                    },
                                );
                            });
                            ui.row().items_center().gap(6.0).children(|ui| {
                                dot(
                                    ui,
                                    &p,
                                    if start_menu_ok {
                                        Status::Ok
                                    } else {
                                        Status::Idle
                                    },
                                );
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_primary,
                                    if start_menu_ok {
                                        "开始菜单：已创建"
                                    } else {
                                        "开始菜单：未找到"
                                    },
                                );
                            });
                        });
                });

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "如果误删了桌面或开始菜单图标，可随时一键恢复",
                        )
                        .w_fill();
                    });
                    if ui
                        .button("重新创建桌面与开始菜单快捷方式")
                        .outline()
                        .clicked()
                    {
                        recreate_clicked = true;
                    }
                });
        });

        if recreate_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RecreateWindowsShortcuts);
        }
    }

    /// 本地服务控制卡片（重启 / 停止本地守护进程）。
    pub(super) fn settings_local_service_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let (status_kind, status_label) = match live.status {
            Status::Ok => (Status::Ok, "运行中"),
            Status::Warn => (Status::Warn, "运行受限"),
            Status::Error => (Status::Error, "未就绪"),
            Status::Idle => (Status::Idle, "启动中…"),
        };

        let mut restart_clicked = false;
        let mut shutdown_clicked = false;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Gear, "本地服务控制", |ui| {
                status_pill(ui, &p, status_kind, status_label);
            });

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "本地服务管理");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "需要查看接口地址或创建 AI 调用密钥时，请前往「本地服务与密钥」页",
                        )
                        .w_fill();
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("重启本地服务")
                            .icon(IconName::Refresh)
                            .outline()
                            .clicked()
                        {
                            restart_clicked = true;
                        }
                        if ui.button("停止本地服务").danger().clicked() {
                            shutdown_clicked = true;
                        }
                    });
                });
        });

        if restart_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RestartDaemon);
        }
        if shutdown_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::ShutdownDaemon);
        }
    }
}
