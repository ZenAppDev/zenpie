use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use zenpie_api::WebSearchMode;
use zenpie_x::ota::UpdateState;

use super::{
    ZENPIE_HOMEPAGE_URL, truncating_mono_chip, web_search_index_to_mode,
    web_search_mode_description, web_search_mode_to_index,
};
use crate::session::Command;
use crate::ui::components::{
    c, dot, metric_text, mono_chip, section_heading, status_pill, text, tonal_section,
};
use crate::ui::state::{LiveMatrix, format_bytes};
use crate::ui::*;

impl ShellView {
    #[inline(never)]
    pub(super) fn settings_startup_tray_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let safe_mode = live.overview.as_ref().is_some_and(|o| o.status.safe_mode);
        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "启动与托盘行为",
                None,
            ));
        if safe_mode {
            card = card.child(self.settings_safe_mode_banner());
        }
        card = card
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "开机自动启动"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "开机后自动启动本地服务并最小化到系统托盘",
                            )),
                    )
                    .child(
                        Switch::new("settings-autostart")
                            .checked(live.autostart)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SetAutostart(*checked));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "关闭主窗口时最小化到托盘",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "保持本地服务在后台运行，可随时从系统托盘图标重新打开主窗口",
                            )),
                    )
                    .child(
                        Switch::new("settings-close-to-tray")
                            .checked(self.close_to_tray())
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_close_to_tray(*checked, cx);
                            })),
                    ),
            );
        card.into_any_element()
    }

    #[inline(never)]
    pub(super) fn settings_websearch_mode_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let mode = live.web_search_policy.mode;
        let active_idx = web_search_mode_to_index(mode);
        let needs_mcp_hint =
            !live.mcp_enabled && matches!(mode, WebSearchMode::Auto | WebSearchMode::Emulate);

        let segmented = self.segmented(
            "settings-websearch-mode",
            &[
                "自动".to_string(),
                "仅使用模型自带搜索".to_string(),
                "使用搜索工具".to_string(),
                "关闭".to_string(),
            ],
            active_idx,
            |this, idx, _, _| {
                let next_mode = web_search_index_to_mode(idx);
                if let Some(live) = &mut this.live
                    && live.web_search_policy.mode != next_mode
                {
                    live.web_search_policy.mode = next_mode;
                    let _ = live.tx.send(Command::SetWebSearchMode(next_mode));
                }
            },
            cx,
        );

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(p, IconName::Globe, "联网搜索", None))
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "默认搜索方式"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                web_search_mode_description(mode),
                            )),
                    )
                    .child(div().flex_none().child(segmented)),
            );

        if needs_mcp_hint {
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, Status::Idle))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "尚未启用 MCP 工具组件；如需在不支持自带搜索的模型上使用搜索工具，请先前往插件管理启用 MCP 工具（mcp-hub）。",
                            )),
                    )
                    .child(
                        Button::new("settings-websearch-install-mcp")
                            .label("前往插件管理")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_plugins(
                                    PluginSection::Marketplace,
                                    PluginCategory::Core,
                                    cx,
                                );
                            })),
                    ),
            );
        }

        card.into_any_element()
    }

    #[cfg(target_os = "windows")]
    #[inline(never)]
    pub(super) fn settings_windows_install_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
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

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::HardDrive,
                "Windows 安装与快捷方式",
                Some(status_pill(p, mode_st, mode_label).into_any_element()),
            ))
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "程序安装目录"))
                    .child(truncating_mono_chip(p, install_dir, cx)),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "快捷方式状态"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(dot(
                                        p,
                                        if info.desktop_shortcut_exists {
                                            Status::Ok
                                        } else {
                                            Status::Idle
                                        },
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        if info.desktop_shortcut_exists {
                                            "桌面快捷方式：已创建"
                                        } else {
                                            "桌面快捷方式：未找到"
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(dot(
                                        p,
                                        if info.start_menu_shortcut_exists {
                                            Status::Ok
                                        } else {
                                            Status::Idle
                                        },
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        if info.start_menu_shortcut_exists {
                                            "开始菜单：已创建"
                                        } else {
                                            "开始菜单：未找到"
                                        },
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "如果误删了桌面或开始菜单图标，可随时一键恢复",
                    ))
                    .child(
                        Button::new("settings-recreate-shortcuts")
                            .label("重新创建桌面与开始菜单快捷方式")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RecreateWindowsShortcuts);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn settings_local_service_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let (status_kind, status_label) = match live.status {
            Status::Ok => (Status::Ok, "运行中"),
            Status::Warn => (Status::Warn, "运行受限"),
            Status::Error => (Status::Error, "未就绪"),
            Status::Idle => (Status::Idle, "启动中…"),
        };

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Settings,
                "本地服务控制",
                Some(status_pill(p, status_kind, status_label).into_any_element()),
            ))
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "本地服务管理"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "需要查看接口地址或创建 AI 调用密钥时，请前往「本地服务与密钥」页",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("settings-daemon-restart")
                                    .label("重启本地服务")
                                    .icon(IconName::RotateCw)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RestartDaemon);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-daemon-shutdown")
                                    .label("停止本地服务")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ShutdownDaemon);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn settings_storage_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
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

        let tile = |label: &'static str, val: String, hint: &'static str| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(14.))
                .rounded(px(10.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(metric_text(p.text_primary, val))
                .child(text(type_scale::SUB, p.text_tertiary(), hint))
        };

        tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::HardDrive,
                "本地存储空间",
                Some(truncating_mono_chip(p, home_dir, cx).into_any_element()),
            ))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(tile("配置与数据", source_size, "config/ 与 data/"))
                    .child(tile("临时缓存", cache_size, "cache/（可安全清理）"))
                    .child(tile("运行日志", logs_size, "logs/（历史日志文件）")),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_secondary,
                            "清理缓存仅删除可重建的临时文件，不会影响你的配置、密钥与技能库。",
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("settings-open-logs-dir")
                                    .label("打开日志文件夹")
                                    .icon(IconName::FileText)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::OpenLogsDir);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("settings-clear-cache")
                                    .label("清理缓存")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ClearCache);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn settings_ota_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let prefs = live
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

        let mut actions = div().flex().items_center().gap(px(8.)).child(
            Button::new("ota-check-now")
                .label(if matches!(ota_state, UpdateState::Checking) {
                    "检查中…"
                } else {
                    "检查更新"
                })
                .icon(IconName::RefreshCw)
                .outline()
                .compact()
                .disabled(is_busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::OtaCheck);
                        live.message = Some("正在检查软件更新…".into());
                    }
                    cx.notify();
                })),
        );

        match &ota_state {
            UpdateState::Available(offer) => {
                let offer_dl = offer.clone();
                actions = actions.child(
                    Button::new("ota-download-now")
                        .label(format!("立即下载 v{}", offer.version))
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaDownload(offer_dl.clone()));
                                live.message = Some("正在下载并校验更新包…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            UpdateState::Ready(_) => {
                actions = actions.child(
                    Button::new("ota-restart-apply")
                        .label("立即重启更新")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaRestartAndApply);
                                live.message = Some("正在重启并完成更新…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            _ => {}
        }

        actions = actions.child(
            Button::new("ota-open-homepage")
                .label("访问官网")
                .icon(IconName::Globe)
                .ghost()
                .compact()
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.open_url(ZENPIE_HOMEPAGE_URL);
                })),
        );

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::RefreshCw,
                "软件更新",
                Some(
                    mono_chip(p, format!("v{}", env!("CARGO_PKG_VERSION")), cx).into_any_element(),
                ),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, st))
                    .child(text(type_scale::SUB, p.text_secondary, state_text)),
            );

        if auto_disabled {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
            ));
        }

        card = card
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "启动与每日自动检查更新",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "发现新版本时在顶部栏给出轻提示，不会打断当前工作",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-check")
                            .checked(prefs.auto_check)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_check = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "发现新版本时自动在后台下载",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "下载并校验完成后仍由你手动决定何时重启生效",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-download")
                            .checked(prefs.auto_download)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_download = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "自动更新常规插件",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "后台自动升级未锁定且无需新增权限的插件；若新版需要更多权限或属于本地原生插件，仍会留待你手动确认",
                            )),
                    )
                    .child(
                        Switch::new("ota-auto-update-plugins")
                            .checked(prefs.auto_update_plugins)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = live
                                        .ota
                                        .as_ref()
                                        .map(|o| o.prefs.clone())
                                        .unwrap_or_default();
                                    next.auto_update_plugins = *checked;
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(div().pt(px(4.)).child(actions));

        card.into_any_element()
    }
}
