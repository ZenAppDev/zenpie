//! 设置 -> 系统与常规（开机自启、托盘行为、命令行工具安装、Windows 快捷方式与本机服务控制）。
//!
//! 联网搜索方式已统一收口至「AI 工具 → 默认策略」（`ui/agents/sections.rs`），
//! 本地存储空间已迁入「设置 → 日志与存储」（`ui/usage/logs.rs`），软件更新已迁入「设置 → 关于」（`ui/settings/about.rs`）。

use cpui::Ui;
use cpui_icons::IconName;

use super::truncating_mono_chip;
use crate::cli_install::CliInstallStatus;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
#[cfg(target_os = "windows")]
use crate::ui::components::dot;
use crate::ui::components::{hairline_h, label, section_heading, status_pill, tonal_section};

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

    /// `zenpie` 命令行工具安装卡片（注册或卸载系统 PATH 中的 `zenpie` 命令）。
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

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Terminal, "命令行工具", |ui| {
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
                    label(ui, type_scale::SUB, p.text_secondary, path_label);
                    truncating_mono_chip(ui, &p, &path_display);
                });

            if info.status == CliInstallStatus::NeedsUpdate
                && let Some(existing) = &info.existing_target
            {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "当前指向");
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
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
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
                        .children(|ui| match info.status {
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
        let local_conn = live.local_connection;
        let (status_kind, status_label) = (local_conn.status(), local_conn.label());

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
