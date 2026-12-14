//! 设置 -> 常规与托盘（自启、托盘行为、联网搜索、Windows 快捷方式、本机服务控制）与 存储与更新（存储空间细分、清理缓存、OTA 更新）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::WebSearchMode;
use zenpie_x::ota::{ReleaseOffer, UpdateChannel, UpdateState};

use super::{
    ZENPIE_HOMEPAGE_URL, open_external_url, truncating_mono_chip, web_search_index_to_mode,
    web_search_mode_description, web_search_mode_to_index,
};
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, metric_text, mono_chip, section_heading, segmented_control,
    status_pill, tonal_section,
};
use crate::ui::state::format_bytes;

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

    /// 本地存储空间卡片（`source` / `cache` / `logs` / `state` 四项指标与日志目录/清理缓存操作）。
    pub(super) fn settings_storage_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let home_dir = live
            .storage
            .as_ref()
            .map(|s| s.home_dir.clone())
            .unwrap_or_else(|| "~/.zenpie".into());
        let source_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.source_bytes))
            .unwrap_or_else(|| "—".into());
        let cache_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.cache_bytes))
            .unwrap_or_else(|| "—".into());
        let logs_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.logs_bytes))
            .unwrap_or_else(|| "—".into());
        let state_size = live
            .storage
            .as_ref()
            .map(|s| format_bytes(s.state_bytes))
            .unwrap_or_else(|| "—".into());

        let mut open_logs = false;
        let mut clear_cache = false;

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::HardDrive, "本地存储空间", |ui| {
                truncating_mono_chip(ui, &p, &home_dir);
            });

            let storage_cols = if ui.window_size().0 < 920.0 { 2 } else { 4 };
            ui.grid_cols(storage_cols)
                .w_fill()
                .gap(10.0)
                .items_stretch()
                .children(|ui| {
                    let tiles = [
                        ("配置与数据", source_size.as_str(), "config/ 与 data/"),
                        ("临时缓存", cache_size.as_str(), "cache/（可安全清理）"),
                        ("运行日志", logs_size.as_str(), "logs/（历史日志文件）"),
                        ("运行态数据", state_size.as_str(), "state/（本地运行状态）"),
                    ];
                    for (title, val, hint) in tiles {
                        ui.column()
                            .w_fill()
                            .min_w(0.0)
                            .p(14.0)
                            .gap(4.0)
                            .rounded(size::CARD_RADIUS)
                            .bg(c(p.surface_container_high))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, title).w_fill();
                                metric_text(ui, p.text_primary, val);
                                label(ui, type_scale::CAPTION, p.text_tertiary, hint).w_fill();
                            });
                    }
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
                            "清理缓存仅删除可重建的临时文件，不会影响你的配置、密钥与技能库。",
                        )
                        .w_fill();
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("打开日志文件夹")
                            .icon(IconName::FileText)
                            .outline()
                            .clicked()
                        {
                            open_logs = true;
                        }
                        if ui.button("清理缓存").outline().clicked() {
                            clear_cache = true;
                        }
                    });
                });
        });

        if open_logs && let Some(live) = &self.live {
            let _ = live.tx.send(Command::OpenLogsDir);
        }
        if clear_cache && let Some(live) = &self.live {
            let _ = live.tx.send(Command::ClearCache);
        }
    }

    /// 软件更新卡片（检查更新、后台下载、立即重启更新与三项自动更新偏好）。
    pub(super) fn settings_ota_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let mut prefs = live
            .ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let auto_disabled = live.ota.as_ref().is_some_and(|o| o.auto_disabled);
        let ota_state = live
            .ota
            .as_ref()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let is_busy = matches!(
            ota_state,
            UpdateState::Checking | UpdateState::Downloading { .. }
        );

        let (st, state_text) = match &ota_state {
            UpdateState::Idle => (
                Status::Idle,
                format!(
                    "当前版本 v{}，可点击下方按钮检查新版本",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
            UpdateState::Checking => (Status::Warn, "正在检查官方最新稳定版本…".to_string()),
            UpdateState::UpToDate => (
                Status::Ok,
                format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
            ),
            UpdateState::Available(offer) => (
                Status::Ok,
                format!("发现新版本 v{}，下载完成后重启即可升级", offer.version),
            ),
            UpdateState::Downloading { version } => {
                (Status::Warn, format!("正在下载并校验 v{version} 更新包…"))
            }
            UpdateState::Ready(prep) => (
                Status::Ok,
                format!("v{} 已下载并校验完成，重启即可生效", prep.version),
            ),
            UpdateState::Failed(err) => (Status::Error, format!("检查或下载更新失败：{err}")),
        };

        let mut prefs_changed = false;
        let mut check_now = false;
        let mut download_offer: Option<ReleaseOffer> = None;
        let mut restart_apply = false;
        let mut open_home = false;

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::Refresh, "软件更新", |ui| {
                mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
            });

            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                dot(ui, &p, st);
                label(ui, type_scale::SUB, p.text_secondary, &state_text).w_fill();
            });

            if auto_disabled {
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
                )
                .w_fill();
            }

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
                            "启动与每日自动检查更新",
                        );
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "发现新版本时在顶部栏给出轻提示，不会打断当前工作",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut prefs.auto_check, "").changed() {
                        prefs_changed = true;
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
                            "发现新版本时自动在后台下载",
                        );
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "下载并校验完成后仍由你手动决定何时重启生效",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut prefs.auto_download, "").changed() {
                        prefs_changed = true;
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
                        label(ui, type_scale::BODY, p.text_primary, "接收预发布测试版");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "开启后可提前体验候选测试版（-rc）；关闭后将在下个正式版自动切回稳定版",
                        )
                        .w_fill();
                    });
                    let mut receive_prereleases = prefs.channel.allows_prereleases();
                    if ui.switch(&mut receive_prereleases, "").changed() {
                        prefs.channel = if receive_prereleases {
                            UpdateChannel::Prerelease
                        } else {
                            UpdateChannel::Stable
                        };
                        prefs_changed = true;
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
                        label(ui, type_scale::BODY, p.text_primary, "自动更新常规插件");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "后台自动升级未锁定且无需新增权限的插件；若新版需要更多权限或属于本地原生插件，仍会留待你手动确认",
                        )
                        .w_fill();
                    });
                    if ui.switch(&mut prefs.auto_update_plugins, "").changed() {
                        prefs_changed = true;
                    }
                });

            ui.row()
                .pt(4.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .children(|ui| {
                if ui
                    .button(if matches!(ota_state, UpdateState::Checking) {
                        "检查中…"
                    } else {
                        "检查更新"
                    })
                    .icon(IconName::Refresh)
                    .outline()
                    .disabled(is_busy)
                    .clicked()
                {
                    check_now = true;
                }

                match &ota_state {
                    UpdateState::Available(offer) => {
                        let btn_text = if offer.is_prerelease {
                            format!("立即下载 v{}（预发布）", offer.version)
                        } else {
                            format!("立即下载 v{}", offer.version)
                        };
                        if ui.button(btn_text).primary().clicked() {
                            download_offer = Some(offer.clone());
                        }
                    }
                    UpdateState::Ready(_) => {
                        if ui.button("立即重启更新").primary().clicked() {
                            restart_apply = true;
                        }
                    }
                    _ => {}
                }

                if ui
                    .button("访问官网")
                    .icon(IconName::Globe)
                    .ghost()
                    .clicked()
                {
                    open_home = true;
                }
            });
        });

        if prefs_changed && let Some(live) = &self.live {
            let _ = live.tx.send(Command::SetUpdatePrefs(prefs));
        }
        if check_now && let Some(live) = &mut self.live {
            let _ = live.tx.send(Command::OtaCheck);
            live.message = Some("正在检查软件更新…".into());
        }
        if let Some(offer) = download_offer
            && let Some(live) = &mut self.live
        {
            let _ = live.tx.send(Command::OtaDownload(offer));
            live.message = Some("正在下载并校验更新包…".into());
        }
        if restart_apply && let Some(live) = &mut self.live {
            let _ = live.tx.send(Command::OtaRestartAndApply);
            live.message = Some("正在重启并完成更新…".into());
        }
        if open_home {
            open_external_url(ZENPIE_HOMEPAGE_URL);
        }
    }
}
