use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::{settings_labeled_value_row, settings_row_split, truncating_mono_chip};
use crate::model::pages::Status;
use crate::model::session::Command;
use crate::model::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{hairline_h, label, section_heading, status_pill, surface_card};
use zenpie_api::CliInstallStatusDto as CliInstallStatus;

impl ShellView {
    pub(super) fn settings_startup_tray_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let safe_mode = live.overview.as_ref().is_some_and(|o| o.status.safe_mode);
        let mut autostart = live.autostart;
        let mut autostart_changed = false;

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::Settings, "启动与托盘行为", |_| {});

            if safe_mode {
                self.settings_safe_mode_banner(ui);
            }

            hairline_h(ui, &p);
            settings_row_split(
                ui,
                &p,
                "开机自动启动",
                "开机后自动启动独立托盘进程与本地服务",
                |ui| {
                    if ui.switch(&mut autostart, "").changed() {
                        autostart_changed = true;
                    }
                },
            );

            hairline_h(ui, &p);
            settings_row_split(
                ui,
                &p,
                "关闭主窗口",
                "自动保存当前页面与窗口位置并释放界面内存",
                |ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "托盘与本地服务常驻");
                },
            );
        });

        if autostart_changed && let Some(live) = &mut self.live {
            live.autostart = autostart;
            let _ = live.tx.send(Command::SetAutostart(autostart));
        }
    }

    pub(super) fn settings_cli_install_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let info = live.cli_install_info.clone();
        let busy = live.cli_install_busy;

        let (status_kind, status_label) = match info.status {
            CliInstallStatus::Installed => (Status::Ok, "已安装"),
            CliInstallStatus::NeedsUpdate => (Status::Warn, "需要更新"),
            CliInstallStatus::NotInstalled => (Status::Idle, "未安装"),
            CliInstallStatus::Conflict => (Status::Warn, "路径被占用"),
        };

        let path_label = if cfg!(target_os = "windows") {
            "用户 PATH 目录"
        } else {
            "命令路径"
        };
        let path_display = info
            .install_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未能确定安装路径".to_string());

        let description = match info.status {
            CliInstallStatus::Installed => {
                if cfg!(target_os = "windows") {
                    "已加入当前用户的 PATH 环境变量，新开终端即可直接运行 zenpie --help 或 zenpie plugins"
                } else {
                    "已在系统路径中注册软链，在终端中可直接运行 zenpie --help、zenpie plugins 等命令"
                }
            }
            CliInstallStatus::NeedsUpdate => {
                "检测到已有软链指向旧位置，点击更新使其指向当前 ZenPie 应用"
            }
            CliInstallStatus::NotInstalled => {
                if cfg!(target_os = "windows") {
                    "将 ZenPie 目录添加到当前用户的 PATH，便于在终端直接管理服务与插件"
                } else if info.requires_elevation {
                    "将创建软链到系统路径，安装时系统会请求管理员授权"
                } else {
                    "将 zenpie 命令软链到系统 PATH，便于在终端直接管理服务与插件"
                }
            }
            CliInstallStatus::Conflict => {
                "目标路径已存在非 ZenPie 软链文件，为避免覆盖其它程序请手动处理后再重试"
            }
        };

        let mut install_clicked = false;
        let mut uninstall_clicked = false;
        let mut refresh_clicked = false;

        surface_card(ui, &p).p(20.0).gap(12.0).show(|ui| {
            section_heading(ui, &p, IconName::Terminal, "命令行工具", |ui| {
                status_pill(ui, &p, status_kind, status_label);
            });

            hairline_h(ui, &p);
            settings_labeled_value_row(ui, &p, path_label, |ui| {
                truncating_mono_chip(ui, &p, &path_display);
            });

            if info.status == CliInstallStatus::NeedsUpdate
                && let Some(existing) = &info.existing_target
            {
                settings_labeled_value_row(ui, &p, "当前指向", |ui| {
                    truncating_mono_chip(ui, &p, existing.display());
                });
            }

            if info.status == CliInstallStatus::Installed && !info.dir_in_path {
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    "当前终端的 PATH 暂未包含该目录，请确认 Shell 配置已引入该路径后重新打开终端",
                )
                .w_fill();
            }

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .show(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).show(|ui| {
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            "在终端中使用 zenpie 命令",
                        );
                        label(ui, type_scale::SUB, p.text_secondary, description).w_fill();
                    });
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(8.0)
                        .show(|ui| match info.status {
                            CliInstallStatus::NotInstalled => {
                                let btn_text = if busy {
                                    "正在安装…"
                                } else {
                                    "安装命令行工具"
                                };
                                if ui
                                    .button(btn_text)
                                    .icon(IconName::Terminal)
                                    .primary()
                                    .disabled(busy || info.executable_path.is_none())
                                    .clicked()
                                {
                                    install_clicked = true;
                                }
                            }
                            CliInstallStatus::NeedsUpdate => {
                                let btn_text = if busy {
                                    "正在更新…"
                                } else {
                                    "更新命令行入口"
                                };
                                if ui
                                    .button(btn_text)
                                    .icon(IconName::Refresh)
                                    .primary()
                                    .disabled(busy || info.executable_path.is_none())
                                    .clicked()
                                {
                                    install_clicked = true;
                                }
                                if info.can_uninstall
                                    && ui.button("卸载").outline().disabled(busy).clicked()
                                {
                                    uninstall_clicked = true;
                                }
                            }
                            CliInstallStatus::Installed => {
                                if ui
                                    .button("重新检测")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    refresh_clicked = true;
                                }
                                if info.can_uninstall {
                                    let btn_text = if busy {
                                        "正在卸载…"
                                    } else {
                                        "卸载命令行工具"
                                    };
                                    if ui.button(btn_text).outline().disabled(busy).clicked() {
                                        uninstall_clicked = true;
                                    }
                                }
                            }
                            CliInstallStatus::Conflict => {
                                if ui
                                    .button("重新检测")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    refresh_clicked = true;
                                }
                            }
                        });
                });
        });

        if let Some(live) = &self.live {
            if install_clicked {
                let _ = live.tx.send(Command::InstallCli);
            }
            if uninstall_clicked {
                let _ = live.tx.send(Command::UninstallCli);
            }
            if refresh_clicked {
                let _ = live.tx.send(Command::RefreshCliInstall);
            }
        }
    }

    #[cfg(target_os = "windows")]
    pub(super) fn settings_windows_shortcuts_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let info = live.windows_shortcuts.clone();
        let busy = live.windows_shortcuts_busy;

        let (status_kind, status_label) = match (info.desktop_present, info.start_menu_present) {
            (true, true) => (Status::Ok, "已创建"),
            (true, false) | (false, true) => (Status::Warn, "部分缺失"),
            (false, false) => (Status::Idle, "未创建"),
        };

        let mut recreate_clicked = false;

        surface_card(ui, &p).p(20.0).gap(12.0).show(|ui| {
            section_heading(
                ui,
                &p,
                IconName::Layers,
                "桌面与开始菜单快捷方式",
                |ui| {
                    status_pill(ui, &p, status_kind, status_label);
                },
            );

            hairline_h(ui, &p);
            settings_labeled_value_row(ui, &p, "桌面快捷方式", |ui| {
                status_pill(
                    ui,
                    &p,
                    if info.desktop_present {
                        Status::Ok
                    } else {
                        Status::Idle
                    },
                    if info.desktop_present {
                        "已存在"
                    } else {
                        "未创建"
                    },
                );
            });
            settings_labeled_value_row(ui, &p, "开始菜单快捷方式", |ui| {
                status_pill(
                    ui,
                    &p,
                    if info.start_menu_present {
                        Status::Ok
                    } else {
                        Status::Idle
                    },
                    if info.start_menu_present {
                        "已存在"
                    } else {
                        "未创建"
                    },
                );
            });

            hairline_h(ui, &p);
            settings_row_split(
                ui,
                &p,
                "重建快捷方式",
                "按当前 ZenPie 程序路径重新创建桌面与开始菜单快捷方式",
                |ui| {
                    let btn_text = if busy {
                        "正在创建…"
                    } else {
                        "重新创建桌面与开始菜单快捷方式"
                    };
                    if ui
                        .button(btn_text)
                        .icon(IconName::Refresh)
                        .outline()
                        .disabled(busy)
                        .clicked()
                    {
                        recreate_clicked = true;
                    }
                },
            );
        });

        if recreate_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RecreateWindowsShortcuts);
        }
    }

    pub(super) fn settings_local_service_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let local_conn = live.local_connection;
        let (status_kind, status_label) = (local_conn.status(), local_conn.label());

        let mut restart_clicked = false;
        let mut shutdown_clicked = false;

        surface_card(ui, &p).p(20.0).gap(12.0).show(|ui| {
            section_heading(ui, &p, IconName::Gear, "本地服务控制", |ui| {
                status_pill(ui, &p, status_kind, status_label);
            });

            hairline_h(ui, &p);
            settings_row_split(
                ui,
                &p,
                "本地服务管理",
                "需要查看接口地址或创建 AI 调用密钥时，请前往「服务与密钥」页",
                |ui| {
                    ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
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
                },
            );
        });

        if restart_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RestartDaemon);
        }
        if shutdown_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::ShutdownDaemon);
        }
    }
}
