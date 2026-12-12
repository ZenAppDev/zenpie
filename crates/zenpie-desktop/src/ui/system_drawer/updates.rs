//! 系统抽屉分区 5：应用更新与本机存储维护（`SystemSection::Updates`）。
//!
//! 全部是 40px 设置行：「检查更新」的结果写在版本行的状态位，「清理缓存」放在它清理的那一行。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled, TestSupportExt as _, Window, div,
};
use zenpie_x::ota::{UpdateChannel, UpdateState};

use super::SystemDrawerView;
use super::helpers::rem_px;
use crate::prefs::{UI_SCALE_DEFAULT_PERCENT, UI_SCALE_MAX_PERCENT, UI_SCALE_MIN_PERCENT};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{
    SectionLabel, SegmentItem, SegmentedUnderline, SettingRow, StatusTone, ZpButton,
    format_storage_bytes,
};
use crate::ui::state::DangerAction;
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
        let ota_btn_w = rem_px(window, 116.0);

        // 全部 7 态锁定 116px（rem 缩放）按钮宽度，避免文案切换抖动
        let check_button = |id: &'static str, label: &'static str| {
            let store = store_check.clone();
            ZpButton::new(id)
                .small()
                .fixed_width(ota_btn_w)
                .label(label)
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| s.ota_check_flow(cx));
                })
                .into_any_element()
        };
        let mut ota_error: Option<String> = None;
        let (ota_status, ota_tone, ota_action): (String, StatusTone, AnyElement) = match ota_state {
            UpdateState::Idle => (
                current_version.clone(),
                StatusTone::Neutral,
                check_button("system-ota-check", "检查更新"),
            ),
            UpdateState::Checking => (
                current_version.clone(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-checking")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("检查中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::UpToDate => (
                format!("{current_version} 已是最新"),
                StatusTone::Neutral,
                check_button("system-ota-recheck", "重新检查"),
            ),
            UpdateState::Available(offer) => {
                let ver = offer.version.clone();
                let status_label = if offer.is_prerelease {
                    format!("可更新到 v{ver}（预发布）")
                } else {
                    format!("可更新到 v{ver}")
                };
                (
                    status_label,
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
                format!("正在下载 v{version}"),
                StatusTone::Neutral,
                ZpButton::new("system-ota-downloading")
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("下载中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::Ready(prepared) => (
                format!("v{} 已下载，重启后生效", prepared.version),
                StatusTone::Warn,
                ZpButton::new("system-ota-apply")
                    .primary()
                    .small()
                    .fixed_width(ota_btn_w)
                    .label("重启并更新")
                    .on_click(move |_, _, cx| {
                        store_restart.update(cx, |s, cx| s.ota_restart_and_apply_flow(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Failed(err) => {
                ota_error = Some(err);
                (
                    "检查失败".to_string(),
                    StatusTone::Err,
                    check_button("system-ota-retry", "重新检查"),
                )
            }
        };

        let pref_switch = |id: &'static str,
                           label: &'static str,
                           checked: bool,
                           apply: fn(&mut UpdatePreferences, bool)| {
            let store = self.store.clone();
            let prefs = update_prefs.clone();
            let row = SettingRow::new(format!("{id}-row"), label).control(
                Switch::new(id)
                    .small()
                    .checked(checked)
                    .disabled(ota_auto_disabled)
                    .accessibility_label(label)
                    .on_change(move |&next, _, cx| {
                        let mut p = prefs.clone();
                        apply(&mut p, next);
                        store.update(cx, |s, cx| s.set_update_prefs_flow(p, cx));
                    }),
            );
            if ota_auto_disabled {
                row.status("已由环境变量关闭", StatusTone::Neutral)
            } else {
                row
            }
        };

        let mut rows: Vec<AnyElement> = vec![
            SettingRow::new("system-ota-row", "版本")
                .status(ota_status, ota_tone)
                .control(ota_action)
                .into_any_element(),
        ];
        if let Some(err) = ota_error {
            rows.push(
                div()
                    .id("system-ota-error")
                    .test_support()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.sm)
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err)
                    .into_any_element(),
            );
        }
        {
            let store_channel = self.store.clone();
            let prefs_channel = update_prefs.clone();
            let active_channel_id = if update_prefs.channel.allows_prereleases() {
                "prerelease"
            } else {
                "stable"
            };
            let channel_seg = SegmentedUnderline::new(
                "system-ota-channel-seg",
                vec![
                    SegmentItem::new("stable", "稳定版"),
                    SegmentItem::new("prerelease", "预发布"),
                ],
                active_channel_id,
            )
            .on_select(move |seg_id: &SharedString, _, cx| {
                let next_channel = if seg_id.as_ref() == "prerelease" {
                    UpdateChannel::Prerelease
                } else {
                    UpdateChannel::Stable
                };
                if next_channel == prefs_channel.channel {
                    return;
                }
                store_channel.update(cx, |s, cx| s.set_update_channel_flow(next_channel, cx));
            });
            let mut channel_row =
                SettingRow::new("system-ota-channel", "发布通道").control(channel_seg);
            if update_prefs.channel.allows_prereleases() {
                channel_row = channel_row.status("含 -rc 测试版", StatusTone::Neutral);
            }
            rows.push(channel_row.into_any_element());
        }
        if let Some(hint) = ota_topbar_hint {
            rows.push(
                SettingRow::new("system-ota-hint", "更新提示")
                    .status(hint, StatusTone::Neutral)
                    .into_any_element(),
            );
        }
        rows.push(
            pref_switch(
                "system-ota-auto-check",
                "自动检查更新",
                update_prefs.auto_check,
                |p, v| p.auto_check = v,
            )
            .into_any_element(),
        );
        rows.push(
            pref_switch(
                "system-ota-auto-download",
                "自动下载更新",
                update_prefs.auto_download,
                |p, v| p.auto_download = v,
            )
            .into_any_element(),
        );

        let storage_group = storage.map(|stats| {
            let store_clear = self.store.clone();
            let size_row = |id: &'static str, label: &'static str, bytes: u64| {
                SettingRow::new(id, label)
                    .status(format_storage_bytes(bytes), StatusTone::Neutral)
                    .into_any_element()
            };
            v_flex()
                .id("system-updates-storage")
                .test_support()
                .w_full()
                .child(SectionLabel::new("存储"))
                .child(
                    SettingRow::new("system-storage-home", "数据目录")
                        .status(stats.home_dir, StatusTone::Neutral)
                        .mono(),
                )
                .child(size_row(
                    "system-storage-source",
                    "配置与数据",
                    stats.source_bytes,
                ))
                .child(
                    SettingRow::new("system-storage-cache", "可重建缓存")
                        .status(format_storage_bytes(stats.cache_bytes), StatusTone::Neutral)
                        .control(
                            ZpButton::new("system-storage-clear-cache")
                                .small()
                                .label("清理缓存")
                                .on_click(move |_, _, cx| {
                                    store_clear.update(cx, |s, cx| s.clear_cache_flow(cx));
                                }),
                        ),
                )
                .child(size_row(
                    "system-storage-logs",
                    "运行日志",
                    stats.logs_bytes,
                ))
                .child(size_row(
                    "system-storage-state",
                    "运行态文件",
                    stats.state_bytes,
                ))
        });

        let restart_armed = model.is_danger_armed(&DangerAction::RestartDaemon);
        let store_autostart = self.store.clone();
        let store_daemon = self.store.clone();
        let store_scale_dec = self.store.clone();
        let store_scale_inc = self.store.clone();
        let store_scale_reset = self.store.clone();
        let reset_w = rem_px(window, 48.0);
        let scale_stepper = h_flex()
            .items_center()
            .gap(tokens.spacing.xs)
            // “重置”占固定槽位：字号为 100% 时留空，步进器不随之左右移动。
            .child(if ui_scale_pct == UI_SCALE_DEFAULT_PERCENT {
                div().w(reset_w).into_any_element()
            } else {
                ZpButton::new("system-ui-scale-reset")
                    .ghost()
                    .small()
                    .fixed_width(reset_w)
                    .label("重置")
                    .tooltip("恢复默认 100%（⌘0）")
                    .on_click(move |_, _, cx| {
                        store_scale_reset.update(cx, |s, cx| s.reset_ui_scale(cx));
                    })
                    .into_any_element()
            })
            .child(
                ZpButton::new("system-ui-scale-dec")
                    .small()
                    .label("−")
                    .accessibility_label("缩小界面字号")
                    .disabled(ui_scale_pct <= UI_SCALE_MIN_PERCENT)
                    .tooltip("缩小字号（⌘-）")
                    .on_click(move |_, _, cx| {
                        store_scale_dec.update(cx, |s, cx| s.adjust_ui_scale_step(-1, cx));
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
                    .accessibility_label("放大界面字号")
                    .disabled(ui_scale_pct >= UI_SCALE_MAX_PERCENT)
                    .tooltip("放大字号（⌘+）")
                    .on_click(move |_, _, cx| {
                        store_scale_inc.update(cx, |s, cx| s.adjust_ui_scale_step(1, cx));
                    }),
            );

        let startup_group = v_flex()
            .w_full()
            .child(SectionLabel::new("启动与维护"))
            .child(
                SettingRow::new("system-autostart-row", "开机自启").control(
                    Switch::new("system-autostart-toggle")
                        .small()
                        .checked(autostart)
                        .accessibility_label("开机自启")
                        .on_change(move |&next, _, cx| {
                            store_autostart.update(cx, |s, cx| s.set_autostart(next, cx));
                        }),
                ),
            )
            .child(SettingRow::new("system-ui-scale-row", "界面字号").control(scale_stepper))
            .child({
                // 重启会中断正在处理的请求，和卸载、移除一样点两次确认。
                let row = SettingRow::new("system-restart-daemon-row", "网关进程");
                let row = if restart_armed {
                    row.status("正在处理的请求会中断", StatusTone::Err)
                } else {
                    row
                };
                row.control(
                    ZpButton::new("system-restart-daemon")
                        .small()
                        .fixed_width(rem_px(window, 80.0))
                        .when(restart_armed, |b| b.danger().confirm_pending(true))
                        .label(if restart_armed {
                            DangerAction::RestartDaemon.confirm_label()
                        } else {
                            "重启网关"
                        })
                        .on_click(move |_, _, cx| {
                            store_daemon.update(cx, |s, cx| {
                                s.trigger_danger_action(DangerAction::RestartDaemon, cx);
                            });
                        }),
                )
            });

        let windows_group = if cfg!(windows) {
            install_info.map(|info| {
                let store_fix = self.store.clone();
                let (shortcut_text, shortcut_tone) = match (
                    info.desktop_shortcut_exists,
                    info.start_menu_shortcut_exists,
                ) {
                    (true, true) => ("已创建", StatusTone::Neutral),
                    (false, true) => ("缺少桌面快捷方式", StatusTone::Warn),
                    (true, false) => ("缺少开始菜单快捷方式", StatusTone::Warn),
                    (false, false) => ("均已缺失", StatusTone::Warn),
                };
                v_flex()
                    .id("system-windows-install")
                    .test_support()
                    .w_full()
                    .child(SectionLabel::new("Windows 安装"))
                    .child(
                        SettingRow::new("system-windows-bin-dir", "安装目录")
                            .status(info.bin_dir.display().to_string(), StatusTone::Neutral)
                            .mono(),
                    )
                    .child(
                        SettingRow::new("system-windows-shortcuts", "快捷方式")
                            .status(shortcut_text, shortcut_tone)
                            .control(
                                ZpButton::new("system-windows-recreate-shortcuts")
                                    .small()
                                    .label("修复")
                                    .on_click(move |_, _, cx| {
                                        store_fix.update(cx, |s, cx| {
                                            s.recreate_windows_shortcuts_flow(cx);
                                        });
                                    }),
                            ),
                    )
            })
        } else {
            None
        };

        v_flex()
            .id("system-section-updates")
            .w_full()
            .py(tokens.spacing.sm)
            .children(rows)
            .when_some(storage_group, |this, el| this.child(el))
            .child(startup_group)
            .when_some(windows_group, |this, el| this.child(el))
    }
}
