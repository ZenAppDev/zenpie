//! 系统抽屉分区 5：应用更新与本机存储维护（`SystemSection::Updates`）。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled, TestSupportExt as _,
    Window, div,
};
use zenpie_x::ota::UpdateState;

use super::SystemDrawerView;
use super::helpers::{kv_row, rem_px, section_heading};
use crate::prefs::{UI_SCALE_DEFAULT_PERCENT, UI_SCALE_MAX_PERCENT, UI_SCALE_MIN_PERCENT};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{StatusTone, ZpButton, format_storage_bytes};
use crate::updater::UpdatePreferences;

impl SystemDrawerView {
    pub(super) fn render_updates_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let current_version = model
            .gateway_status()
            .map(|s| format!("v{}", s.version))
            .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
        let autostart = model.is_autostart_enabled();
        let ui_scale_pct = model.ui_scale_percent();
        let update_prefs = model.effective_update_prefs();
        let ota_state = model
            .ota()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let ota_topbar_hint = model.ota().and_then(|o| o.topbar_hint.clone());
        let ota_auto_disabled = model.ota().is_some_and(|o| o.auto_disabled);
        let storage = model.storage().cloned();
        let install_info = model.install_info().cloned();

        let store_check = self.store.clone();
        let store_download = self.store.clone();
        let store_restart = self.store.clone();
        let store_autostart = self.store.clone();
        let store_daemon = self.store.clone();
        let store_scale_dec = self.store.clone();
        let store_scale_inc = self.store.clone();
        let store_scale_reset = self.store.clone();
        let store_auto_check = self.store.clone();
        let store_auto_dl = self.store.clone();
        let prefs_for_check = update_prefs.clone();
        let prefs_for_dl = update_prefs.clone();
        let ota_btn_w = rem_px(window, 116.0);

        // 全部 7 态锁定 116px（rem 缩放）按钮宽度，避免文案切换抖动
        let (ota_status_text, ota_tone, ota_action_el) = match ota_state {
            UpdateState::Idle => (
                "尚未检查更新".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-check")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("检查更新")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Checking => (
                "正在检查新版本…".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-checking")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("检查中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::UpToDate => (
                "当前已是最新版本".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-recheck")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重新检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Available(offer) => {
                let ver = offer.version.clone();
                (
                    format!("发现新版本 v{ver}"),
                    StatusTone::Warn,
                    ZpButton::new("system-ota-download")
                        .primary()
                        .small()
                        .fixed_width(ota_btn_w)
                        .label("下载更新")
                        .on_click(move |_, _, cx| {
                            store_download
                                .update(cx, |s, cx| s.ota_download_flow(offer.clone(), cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateState::Downloading { version } => (
                format!("正在下载 v{version} 并校验 SHA-256"),
                StatusTone::Neutral,
                ZpButton::new("system-ota-downloading")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("下载中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::Ready(prepared) => (
                format!("v{} 已下载完成，重启后生效", prepared.version),
                StatusTone::Neutral,
                ZpButton::new("system-ota-apply")
                    .primary()
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重启并应用更新")
                    .on_click(move |_, _, cx| {
                        store_restart.update(cx, |s, cx| s.ota_restart_and_apply_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Failed(err) => (
                format!("更新检查失败：{err}"),
                StatusTone::Err,
                ZpButton::new("system-ota-retry")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重试检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check_flow(cx));
                    })
                    .into_any_element(),
            ),
        };

        let status_color = match ota_tone {
            StatusTone::Neutral => c.ink_2,
            StatusTone::Live => c.live_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Err => c.err_fg,
        };

        let storage_section = storage.map(|stats| {
            let store_clear = self.store.clone();
            v_flex()
                .id("system-updates-storage")
                .test_support()
                .w_full()
                .border_b_1()
                .border_color(c.line)
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(section_heading("本机存储占用", cx))
                        .child(
                            ZpButton::new("system-storage-clear-cache")
                                .small()
                                .label("清理缓存")
                                .on_click(move |_, _, cx| {
                                    store_clear.update(cx, |s, cx| s.clear_cache_flow(cx));
                                }),
                        ),
                )
                .child(kv_row("数据目录", stats.home_dir, true, cx))
                .child(kv_row(
                    "配置与数据",
                    format_storage_bytes(stats.source_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "可重建缓存",
                    format_storage_bytes(stats.cache_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "运行日志",
                    format_storage_bytes(stats.logs_bytes),
                    true,
                    cx,
                ))
                .child(kv_row(
                    "运行态文件",
                    format_storage_bytes(stats.state_bytes),
                    true,
                    cx,
                ))
        });

        let windows_install_section = if cfg!(windows) {
            install_info.map(|info| {
                let store_fix = self.store.clone();
                v_flex()
                    .id("system-windows-install")
                    .test_support()
                    .w_full()
                    .border_t_1()
                    .border_color(c.line)
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.lg)
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(section_heading("Windows 快捷方式", cx))
                            .child(
                                ZpButton::new("system-windows-recreate-shortcuts")
                                    .small()
                                    .label("修复快捷方式")
                                    .on_click(move |_, _, cx| {
                                        store_fix.update(cx, |s, cx| {
                                            s.recreate_windows_shortcuts_flow(cx);
                                        });
                                    }),
                            ),
                    )
                    .child(kv_row(
                        "安装目录",
                        info.bin_dir.display().to_string(),
                        true,
                        cx,
                    ))
                    .child(kv_row(
                        "桌面快捷方式",
                        if info.desktop_shortcut_exists {
                            "已创建"
                        } else {
                            "缺失"
                        },
                        false,
                        cx,
                    ))
                    .child(kv_row(
                        "开始菜单快捷方式",
                        if info.start_menu_shortcut_exists {
                            "已创建"
                        } else {
                            "缺失"
                        },
                        false,
                        cx,
                    ))
            })
        } else {
            None
        };

        v_flex()
            .id("system-section-updates")
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        v_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.md)
                            .gap(tokens.spacing.sm)
                            .child(section_heading("客户端与网关版本", cx))
                            .child(kv_row("当前版本", current_version, true, cx))
                            .child(kv_row("发布通道", "稳定版（Official）", false, cx))
                            .when_some(ota_topbar_hint, |this, hint| {
                                this.child(kv_row("更新提示", hint, false, cx))
                            })
                            .when(ota_auto_disabled, |this| {
                                this.child(kv_row("自动更新策略", "已由环境变量禁用", false, cx))
                            }),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.md)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(status_color)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(ota_status_text),
                            )
                            .child(ota_action_el),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("自动检查更新"),
                            )
                            .child(
                                Switch::new("system-ota-auto-check")
                                    .small()
                                    .checked(update_prefs.auto_check)
                                    .disabled(ota_auto_disabled)
                                    .accessibility_label("自动检查更新")
                                    .on_change(move |&next, _, cx| {
                                        let mut p: UpdatePreferences = prefs_for_check.clone();
                                        p.auto_check = next;
                                        store_auto_check.update(cx, |s, cx| {
                                            s.set_update_prefs_flow(p, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("自动下载已校验更新包"),
                            )
                            .child(
                                Switch::new("system-ota-auto-download")
                                    .small()
                                    .checked(update_prefs.auto_download)
                                    .disabled(ota_auto_disabled)
                                    .accessibility_label("自动下载已校验更新包")
                                    .on_change(move |&next, _, cx| {
                                        let mut p: UpdatePreferences = prefs_for_dl.clone();
                                        p.auto_download = next;
                                        store_auto_dl.update(cx, |s, cx| {
                                            s.set_update_prefs_flow(p, cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when_some(storage_section, |this, el| this.child(el))
            .child(
                v_flex()
                    .w_full()
                    .child(
                        div()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.sm)
                            .child(section_heading("启动与维护", cx)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("开机自启"),
                            )
                            .child(
                                Switch::new("system-autostart-toggle")
                                    .small()
                                    .checked(autostart)
                                    .accessibility_label("开机自启")
                                    .on_change(move |&next, _, cx| {
                                        store_autostart.update(cx, |s, cx| {
                                            s.set_autostart(next, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("界面字号"),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .when(ui_scale_pct != UI_SCALE_DEFAULT_PERCENT, |this| {
                                        this.child(
                                            ZpButton::new("system-ui-scale-reset")
                                                .ghost()
                                                .small()
                                                .label("重置")
                                                .tooltip("恢复默认 100%（⌘0）")
                                                .on_click(move |_, _, cx| {
                                                    store_scale_reset.update(cx, |s, cx| {
                                                        s.reset_ui_scale(cx);
                                                    });
                                                }),
                                        )
                                    })
                                    .child(
                                        ZpButton::new("system-ui-scale-dec")
                                            .small()
                                            .label("−")
                                            .disabled(ui_scale_pct <= UI_SCALE_MIN_PERCENT)
                                            .tooltip("缩小字号（⌘-）")
                                            .on_click(move |_, _, cx| {
                                                store_scale_dec.update(cx, |s, cx| {
                                                    s.adjust_ui_scale_step(-1, cx);
                                                });
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w(rem_px(window, 44.0))
                                            .flex()
                                            .justify_center()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(format!("{ui_scale_pct}%")),
                                    )
                                    .child(
                                        ZpButton::new("system-ui-scale-inc")
                                            .small()
                                            .label("+")
                                            .disabled(ui_scale_pct >= UI_SCALE_MAX_PERCENT)
                                            .tooltip("放大字号（⌘+）")
                                            .on_click(move |_, _, cx| {
                                                store_scale_inc.update(cx, |s, cx| {
                                                    s.adjust_ui_scale_step(1, cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
                            .border_b_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("网关进程"),
                            )
                            .child(
                                ZpButton::new("system-restart-daemon")
                                    .small()
                                    .label("重启网关")
                                    .on_click(move |_, _, cx| {
                                        store_daemon.update(cx, |s, cx| {
                                            s.restart_daemon(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when_some(windows_install_section, |this, el| this.child(el))
    }
}
