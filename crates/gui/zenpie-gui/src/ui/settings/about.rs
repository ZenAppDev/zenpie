mod changelog;
mod links;
mod prefs;

use std::collections::BTreeSet;

use super::about_notes::{ParsedReleaseNotes, parse_release_notes};
use super::{ZENPIE_HOMEPAGE_URL, open_external_url};
use crate::model::pages::Status;
use crate::model::session::Command;
use crate::model::tokens::{Palette, size, type_scale};
use crate::model::util::{ReleaseOffer, UpdatePreferences, UpdateState};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, banner_card, c, dot, hairline_h, info_pill, label, mono_chip, padded_page,
    page_header_bar, scroll_column, status_pill, subtle_pill, surface_card, tonal_card, weight,
};
use crate::ui::update_dialog::{
    ota_download_progress, ota_external_manager, ota_previous_version,
    render_ota_external_manager_card, render_ota_progress_bar,
};
use changelog::{render_expand_toggle, render_notes_sections};
use cpui::Ui;
use cpui_icons::IconName;

pub(super) const ZENPIE_REPO_URL: &str = "https://github.com/ZenAppDev/zenpie";
pub(super) const ZENPIE_RELEASES_URL: &str = "https://github.com/ZenAppDev/zenpie/releases";
pub(super) const ZENPIE_ISSUES_URL: &str = "https://github.com/ZenAppDev/zenpie/issues";
pub(super) const ZENPIE_PLUGINS_REPO_URL: &str = "https://github.com/ZenAppDev/zenpie-plugins";
const DEFAULT_INCOMING_PREVIEW_ITEMS: usize = 6;

struct IncomingReleaseView {
    version: String,
    is_prerelease: bool,
    is_ready: bool,
    raw_notes: Option<String>,
    notes_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct AboutUiState {
    incoming_notes_expanded: bool,
    pub(super) current_notes_expanded: bool,
    pub(super) history_expanded: bool,
    pub(super) expanded_history_versions: BTreeSet<String>,
    cached_update_notes: Option<(String, Option<String>, Option<String>)>,
    parsed_incoming_key: Option<String>,
    parsed_incoming: ParsedReleaseNotes,
}

impl AboutUiState {
    fn ensure_incoming_notes(&mut self, raw: Option<&str>) {
        let key = raw.unwrap_or("");
        if self.parsed_incoming_key.as_deref() != Some(key) {
            self.parsed_incoming = if key.is_empty() {
                ParsedReleaseNotes::default()
            } else {
                parse_release_notes(key)
            };
            self.parsed_incoming_key = Some(key.to_string());
        }
    }
}

#[inline(never)]
fn about_card_header_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| {
            ui.row().items_center().gap(10.0).show(|ui| {
                ui.row()
                    .size(30.0, 30.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.primary_container))
                    .center()
                    .show(|ui| {
                        ui.icon(icon)
                            .size(15.0)
                            .text_color(c(p.on_primary_container));
                    });
                label(ui, type_scale::GROUP, p.text_primary, title).font_weight(weight(600));
            });
            ui.row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| right(ui));
        });
}

pub(super) fn about_card_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    mut right: impl FnMut(&mut Ui<'_>),
) {
    about_card_header_dyn(ui, p, icon, title, &mut right);
}

fn about_meta_item(ui: &mut Ui<'_>, p: &Palette, title: &str, value: String) {
    ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
        label(ui, type_scale::CAPTION, p.text_tertiary, title).w_fill();
        label(ui, type_scale::SUB, p.text_primary, value)
            .font_weight(weight(500))
            .w_fill();
    });
}

fn release_tag_url(version: &str) -> String {
    format!(
        "{ZENPIE_REPO_URL}/releases/tag/v{}",
        version.trim().trim_start_matches('v')
    )
}

fn describe_ota_state(
    target_label: &str,
    cur: &str,
    ota_state: &UpdateState,
    prefs: &UpdatePreferences,
    auto_disabled: bool,
    is_gateway: bool,
) -> (Status, String, String, Option<(Status, &'static str)>) {
    match ota_state {
        UpdateState::Idle => (
            Status::Idle,
            format!("{target_label} v{cur}"),
            "可随时检查官方新版本".into(),
            None,
        ),
        UpdateState::Checking => (
            Status::Warn,
            format!("正在检查{target_label}更新…"),
            if prefs.channel.allows_prereleases() {
                "正在检查官方最新正式版与预发布版本"
            } else {
                "正在检查官方最新稳定版本"
            }
            .into(),
            Some((Status::Warn, "检查中")),
        ),
        UpdateState::UpToDate => (
            Status::Ok,
            format!("{target_label}已是最新版本"),
            format!("当前版本 v{cur} 已是官方最新版本"),
            Some((Status::Ok, "已是最新")),
        ),
        UpdateState::Available(offer) => (
            Status::Ok,
            format!("{target_label}发现新版本 v{}", offer.version),
            "确认后即可下载并升级".into(),
            Some((
                Status::Ok,
                if offer.is_prerelease {
                    "发现预发布版"
                } else {
                    "有可用更新"
                },
            )),
        ),
        UpdateState::Downloading { version } => (
            Status::Warn,
            format!("正在下载{target_label} v{version}"),
            "正在下载并校验更新包，请稍候".into(),
            Some((Status::Warn, "下载中")),
        ),
        UpdateState::Applying { version } => (
            Status::Warn,
            format!("正在更新{target_label} v{version}"),
            if is_gateway {
                "服务正在重启生效，客户端将自动恢复连接"
            } else {
                "正在替换客户端程序并重启，请稍候"
            }
            .into(),
            Some((Status::Warn, "更新中")),
        ),
        UpdateState::Ready(prep) => {
            let desc = if is_gateway {
                "更新包已校验完成，重启服务即可生效（客户端无需退出）"
            } else if prefs.auto_apply_when_idle && !auto_disabled {
                "更新包已校验完成，空闲后自动重启生效（也可立即手动重启）"
            } else {
                "更新包已校验完成，重启客户端即可生效"
            };
            (
                Status::Ok,
                format!("{target_label} v{} 已就绪", prep.version),
                desc.into(),
                Some((Status::Ok, "待重启生效")),
            )
        }
        UpdateState::Failed(err) => (
            Status::Error,
            format!("{target_label}更新检查或下载失败"),
            err.to_string(),
            Some((Status::Error, "检查失败")),
        ),
    }
}

fn resolve_notes_pair(
    version: &str,
    direct_notes: Option<&str>,
    direct_url: Option<&str>,
    cached: Option<&(String, Option<String>, Option<String>)>,
    disk_offer: Option<&ReleaseOffer>,
) -> (Option<String>, Option<String>) {
    let c = cached.filter(|(v, _, _)| v == version);
    let notes = direct_notes
        .map(str::to_string)
        .or_else(|| c.and_then(|(_, n, _)| n.clone()))
        .or_else(|| disk_offer.and_then(|o| o.release_notes.clone()));
    let url = direct_url
        .map(str::to_string)
        .or_else(|| c.and_then(|(_, _, u)| u.clone()))
        .or_else(|| disk_offer.and_then(|o| o.notes_url.clone()));
    (notes, url)
}

impl ShellView {
    pub(super) fn live_about_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let slot = ui.local("settings-about-ui-state", || {
            std::sync::Arc::new(std::sync::Mutex::new(AboutUiState::default()))
        });
        let mut about_state = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_live = self.live.is_some();

        padded_page(ui)
            .max_w(size::SETTINGS_MAX_W)
            .gap(16.0)
            .show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "关于",
                    Some("品牌版本、软件更新、变更日志与开源项目信息"),
                    |_| {},
                );
                scroll_column(ui).gap(16.0).show(|ui| {
                    self.about_identity_card(ui);
                    self.about_ota_card(ui, &mut about_state);
                    if has_live {
                        self.about_update_prefs_card(ui);
                    }
                    self.about_changelog_card(ui, &mut about_state);
                    self.about_community_card(ui);
                });
            });
    }

    fn about_identity_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let app_ver = env!("CARGO_PKG_VERSION");
        let daemon_ver = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|o| o.status.version.clone())
            .filter(|v| !v.is_empty());
        let os_name = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            "linux" => "Linux",
            other => other,
        };
        let platform_label = format!("{os_name} · {}", std::env::consts::ARCH);
        let ota_status = self
            .live
            .as_ref()
            .and_then(|l| l.gui_ota.as_ref())
            .map(|o| &o.status);
        let prev_ver =
            ota_previous_version(ota_status).map(|v| v.trim_start_matches('v').to_string());
        let pre_channel = self
            .live
            .as_ref()
            .and_then(|l| l.gui_ota.as_ref().or(l.gateway_ota.as_ref()))
            .is_some_and(|o| o.prefs.channel.allows_prereleases());
        let brand_bmp = if p.is_dark() {
            self.brand_dark.as_ref()
        } else {
            self.brand_light.as_ref()
        };
        let mut copy_version = false;

        surface_card(ui, &p).p(24.0).gap(20.0).show(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .show(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(280.0)
                        .items_center()
                        .gap(16.0)
                        .show(|ui| {
                            if let Some(bmp) = brand_bmp {
                                ui.image(bmp).size(60.0, 60.0);
                            } else {
                                ui.row()
                                    .size(60.0, 60.0)
                                    .rounded(size::SHEET_RADIUS)
                                    .bg(c(p.primary_container))
                                    .center()
                                    .show(|ui| {
                                        ui.icon(IconName::Sparkle)
                                            .size(28.0)
                                            .text_color(c(p.on_primary_container));
                                    });
                            }
                            ui.column().w_fill().min_w(0.0).gap(6.0).show(|ui| {
                                ui.row().flex_wrap().items_center().gap(10.0).show(|ui| {
                                    ui.text("ZenPie")
                                        .text_size(26.0)
                                        .font_weight(weight(700))
                                        .line_height(32.0)
                                        .text_color(c(p.text_primary));
                                    label(
                                        ui,
                                        type_scale::GROUP,
                                        p.accent_text,
                                        format!("v{app_ver}"),
                                    )
                                    .font_weight(weight(600));
                                    if app_ver.contains('-') {
                                        info_pill(ui, &p, "预发布版");
                                    } else {
                                        subtle_pill(ui, &p, "正式版");
                                    }
                                });
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "面向多款 AI 工具的轻量纯 Rust 桌面工作台与本地网关",
                                )
                                .w_fill();
                            });
                        });
                    if ui
                        .button("复制版本信息")
                        .icon(IconName::Copy)
                        .outline()
                        .clicked()
                    {
                        copy_version = true;
                    }
                });

            hairline_h(ui, &p);
            let cols = if ui.window_size().0 < 1180.0 { 2 } else { 4 };
            ui.grid_cols(cols)
                .w_fill()
                .gap(14.0)
                .items_stretch()
                .show(|ui| {
                    about_meta_item(ui, &p, "运行平台", platform_label.clone());
                    about_meta_item(
                        ui,
                        &p,
                        if self.is_remote_workspace() {
                            "当前远程服务"
                        } else {
                            "本地服务"
                        },
                        daemon_ver
                            .as_ref()
                            .map_or_else(|| "未连接".into(), |v| format!("v{v}")),
                    );
                    about_meta_item(
                        ui,
                        &p,
                        "更新通道",
                        if pre_channel {
                            "预发布通道"
                        } else {
                            "稳定版通道"
                        }
                        .into(),
                    );
                    about_meta_item(
                        ui,
                        &p,
                        if prev_ver.is_some() {
                            "上次升级自"
                        } else {
                            "开源许可"
                        },
                        prev_ver
                            .as_ref()
                            .map_or_else(|| "MIT License".into(), |v| format!("v{v}")),
                    );
                });
        });

        if copy_version {
            let summary = match &daemon_ver {
                Some(dv) => {
                    format!("ZenPie v{app_ver} ({platform_label}) · daemon v{dv} · MIT License")
                }
                None => format!("ZenPie v{app_ver} ({platform_label}) · MIT License"),
            };
            ui.copy_text(&summary);
            self.push_toast("已复制版本信息", false);
        }
    }

    fn about_ota_card(&mut self, ui: &mut Ui<'_>, about_state: &mut AboutUiState) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
                about_card_header(ui, &p, IconName::Refresh, "软件更新", |_| {});
                label(ui, type_scale::SUB, p.text_secondary, "正在初始化更新状态…").w_fill();
            });
            return;
        };

        let gui_ota = live.gui_ota.as_ref();
        let gw_ota = live.gateway_ota.as_ref();
        let can_apply_both = live.can_apply_both_updates();
        let gw_connected = live.active_connection().is_online();
        let gw_ver = live
            .overview
            .as_ref()
            .map(|o| o.status.version.clone())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                live.active_workspace
                    .is_local()
                    .then(|| live.local_version.clone())
                    .flatten()
            })
            .unwrap_or_else(|| "未知".to_string());
        let gw_label = if live.active_workspace.is_local() {
            "本地服务 (zenpie)"
        } else {
            "远程服务 (zenpie)"
        };

        let prefs = gui_ota
            .or(gw_ota)
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let gui_auto_disabled = gui_ota.is_some_and(|o| o.auto_disabled);
        let gw_auto_disabled = gw_ota.is_some_and(|o| o.auto_disabled);
        let gui_state = gui_ota
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let gw_state = gw_ota.map(|o| o.state.clone()).unwrap_or(UpdateState::Idle);
        let gui_busy = matches!(
            gui_state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Applying { .. }
        );
        let gw_busy = matches!(
            gw_state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Applying { .. }
        );
        let any_busy = gui_busy || gw_busy;
        let restarting = self.ota_restarting || crate::model::updater::is_ota_apply_in_progress();

        let (gui_st, gui_title, gui_desc, gui_badge) = describe_ota_state(
            "桌面客户端",
            env!("CARGO_PKG_VERSION"),
            &gui_state,
            &prefs,
            gui_auto_disabled,
            false,
        );
        let (gw_st, gw_title, gw_desc, gw_badge) =
            describe_ota_state(gw_label, &gw_ver, &gw_state, &prefs, gw_auto_disabled, true);

        let primary_ota = if gui_ota.is_some_and(|o| o.has_pending_or_available()) {
            gui_ota
        } else {
            gw_ota.or(gui_ota)
        };
        let primary_state = primary_ota
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let primary_status = primary_ota.map(|o| &o.status);
        let offer_for = |ver: &str| {
            primary_status
                .and_then(|s| s.offer.as_ref())
                .filter(|o| o.version == ver)
        };
        let incoming_release = match &primary_state {
            UpdateState::Available(offer) => {
                about_state.cached_update_notes = Some((
                    offer.version.clone(),
                    offer.release_notes.clone(),
                    offer.notes_url.clone(),
                ));
                Some(IncomingReleaseView {
                    version: offer.version.clone(),
                    is_prerelease: offer.is_prerelease,
                    is_ready: false,
                    raw_notes: offer.release_notes.clone(),
                    notes_url: offer.notes_url.clone(),
                })
            }
            UpdateState::Downloading { version } => {
                let (raw_notes, notes_url) = resolve_notes_pair(
                    version,
                    None,
                    None,
                    about_state.cached_update_notes.as_ref(),
                    offer_for(version),
                );
                Some(IncomingReleaseView {
                    version: version.clone(),
                    is_prerelease: version.contains('-'),
                    is_ready: false,
                    raw_notes,
                    notes_url,
                })
            }
            UpdateState::Ready(prep) => {
                if prep.manifest.release_notes.is_some() || prep.manifest.notes_url.is_some() {
                    about_state.cached_update_notes = Some((
                        prep.version.clone(),
                        prep.manifest.release_notes.clone(),
                        prep.manifest.notes_url.clone(),
                    ));
                }
                let (raw_notes, notes_url) = resolve_notes_pair(
                    &prep.version,
                    prep.manifest.release_notes.as_deref(),
                    prep.manifest.notes_url.as_deref(),
                    about_state.cached_update_notes.as_ref(),
                    offer_for(&prep.version),
                );
                Some(IncomingReleaseView {
                    version: prep.version.clone(),
                    is_prerelease: prep.version.contains('-'),
                    is_ready: true,
                    raw_notes,
                    notes_url,
                })
            }
            _ => None,
        };

        let mut check_all = false;
        let mut apply_both = false;
        let mut download_gui = None;
        let mut restart_gui = false;
        let mut download_gw = None;
        let mut restart_gw = false;
        let mut open_url = None;
        let mut copy_mgr_cmd = None;
        let gui_ext_mgr = ota_external_manager(gui_ota.map(|o| &o.status));
        let gw_ext_mgr = ota_external_manager(gw_ota.map(|o| &o.status));

        surface_card(ui, &p).p(20.0).gap(16.0).show(|ui| {
            about_card_header(ui, &p, IconName::Refresh, "软件更新", |ui| {
                if can_apply_both
                    && ui
                        .button(if restarting {
                            "正在一起更新…"
                        } else {
                            "一键一起更新"
                        })
                        .icon(IconName::Sparkle)
                        .primary()
                        .disabled(restarting)
                        .clicked()
                {
                    apply_both = true;
                }
                if ui
                    .button(if any_busy { "检查中…" } else { "检查更新" })
                    .icon(IconName::Refresh)
                    .outline()
                    .disabled(any_busy)
                    .clicked()
                {
                    check_all = true;
                }
            });

            tonal_card(ui, &p).p(14.0).gap(10.0).show(|ui| {
                ui.row().w_fill().flex_wrap().items_center().justify_between().gap(10.0).show(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(3.0).show(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            dot(ui, &p, gui_st);
                            label(ui, type_scale::BODY, p.text_primary, &gui_title)
                                .font_weight(weight(600));
                            mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
                            if let Some((bst, blbl)) = gui_badge {
                                status_pill(ui, &p, bst, blbl);
                            }
                        });
                        label(ui, type_scale::SUB, p.text_secondary, &gui_desc).w_fill();
                    });
                    if gui_ext_mgr.is_none() {
                        if let UpdateState::Available(offer) = &gui_state {
                            let lbl = if offer.is_prerelease {
                                format!("下载客户端 v{}（预发布）", offer.version)
                            } else {
                                format!("下载客户端 v{}", offer.version)
                            };
                            if ui.button(lbl).primary().clicked() {
                                download_gui = Some(offer.clone());
                            }
                        } else if matches!(gui_state, UpdateState::Ready(_))
                            && ui
                                .button(if restarting {
                                    "正在重启客户端…"
                                } else {
                                    "重启更新客户端"
                                })
                                .primary()
                                .disabled(restarting)
                                .clicked()
                        {
                            restart_gui = true;
                        }
                    }
                });
                if let UpdateState::Downloading { version } = &gui_state {
                    let (done, total) = ota_download_progress(gui_ota.map(|o| &o.status), version);
                    render_ota_progress_bar(ui, &p, done, total);
                }
                if let Some(mgr) = gui_ext_mgr
                    && let Some(cmd) = render_ota_external_manager_card(ui, &p, mgr)
                {
                    copy_mgr_cmd = Some(cmd);
                }
            });

            tonal_card(ui, &p).p(14.0).gap(10.0).show(|ui| {
                if !gw_connected {
                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                        dot(ui, &p, Status::Idle);
                        label(ui, type_scale::BODY, p.text_primary, gw_label)
                            .font_weight(weight(600));
                        subtle_pill(ui, &p, "未连接");
                    });
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "尚未连接到运行中的服务，连接本地或远程服务后可独立检查与升级服务。",
                    )
                    .w_fill();
                } else {
                    ui.row().w_fill().flex_wrap().items_center().justify_between().gap(10.0).show(|ui| {
                        ui.column().w_fill().min_w(220.0).gap(3.0).show(|ui| {
                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                dot(ui, &p, gw_st);
                                label(ui, type_scale::BODY, p.text_primary, &gw_title)
                                    .font_weight(weight(600));
                                mono_chip(ui, &p, format!("v{}", gw_ver.trim_start_matches('v')));
                                if let Some((bst, blbl)) = gw_badge {
                                    status_pill(ui, &p, bst, blbl);
                                }
                            });
                            label(ui, type_scale::SUB, p.text_secondary, &gw_desc).w_fill();
                        });
                        if gw_ext_mgr.is_none() {
                            if let UpdateState::Available(offer) = &gw_state {
                                let lbl = if offer.is_prerelease {
                                    format!("下载服务 v{}（预发布）", offer.version)
                                } else {
                                    format!("下载服务 v{}", offer.version)
                                };
                                if ui.button(lbl).primary().clicked() {
                                    download_gw = Some(offer.clone());
                                }
                            } else if matches!(gw_state, UpdateState::Ready(_))
                                && ui.button("重启更新服务").primary().clicked()
                            {
                                restart_gw = true;
                            }
                        }
                    });
                    if let UpdateState::Downloading { version } = &gw_state {
                        let (done, total) =
                            ota_download_progress(gw_ota.map(|o| &o.status), version);
                        render_ota_progress_bar(ui, &p, done, total);
                    }
                    if let Some(mgr) = gw_ext_mgr
                        && let Some(cmd) = render_ota_external_manager_card(ui, &p, mgr)
                    {
                        copy_mgr_cmd = Some(cmd);
                    }
                }
            });

            if gui_auto_disabled {
                banner_card(
                    ui,
                    &p,
                    Status::Warn,
                    IconName::Warning,
                    "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
                    |_| {},
                );
            }

            if let Some(rel) = incoming_release {
                about_state.ensure_incoming_notes(rel.raw_notes.as_deref());
                let parsed = &about_state.parsed_incoming;
                let mut expanded = about_state.incoming_notes_expanded;
                let target_url = rel
                    .notes_url
                    .or_else(|| parsed.full_changelog_url.clone())
                    .unwrap_or_else(|| release_tag_url(&rel.version));

                tonal_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                    ui.row().w_fill().flex_wrap().items_center().justify_between().gap(10.0).show(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            ui.icon(IconName::Sparkle).size(14.0).text_color(c(p.accent_text));
                            let heading = if rel.is_ready {
                                format!("待应用版本 v{} 更新内容", rel.version)
                            } else {
                                format!("新版本 v{} 更新内容", rel.version)
                            };
                            label(ui, type_scale::BODY, p.text_primary, heading).font_weight(weight(600));
                            if rel.is_prerelease {
                                info_pill(ui, &p, "预发布");
                            }
                        });
                        if ui.button("在 GitHub 查看").icon(IconName::ExternalLink).ghost().clicked() {
                            open_url = Some(target_url.clone());
                        }
                    });

                    if parsed.is_empty() {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "该发布版本未附带正文更新说明，可点击右侧「在 GitHub 查看」浏览完整发布页。",
                        )
                        .w_fill();
                    } else {
                        hairline_h(ui, &p);
                        let limit = (!expanded).then_some(DEFAULT_INCOMING_PREVIEW_ITEMS);
                        render_notes_sections(ui, &p, &parsed.sections, limit);
                        let total = parsed.total_items();
                        if total > DEFAULT_INCOMING_PREVIEW_ITEMS || parsed.full_changelog_url.is_some() {
                            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                                render_expand_toggle(ui, &mut expanded, total, DEFAULT_INCOMING_PREVIEW_ITEMS);
                                if let Some(cmp) = &parsed.full_changelog_url
                                    && ui.button("查看完整代码对比").icon(IconName::GitBranch).ghost().clicked()
                                {
                                    open_url = Some(cmp.clone());
                                }
                            });
                        }
                    }
                });
                about_state.incoming_notes_expanded = expanded;
            }
        });

        if let Some(live) = &mut self.live {
            if check_all {
                let _ = live.tx.send(Command::OtaCheck);
                live.message = Some("正在检查客户端与服务更新…".into());
            }
            if apply_both {
                self.ota_restarting = true;
                let _ = live.tx.send(Command::OtaApplyBoth);
                live.message = Some("正在同时更新客户端与本地服务…".into());
            }
            if let Some(offer) = download_gui {
                let _ = live.tx.send(Command::OtaDownloadGui(offer));
                live.message = Some("正在下载并校验客户端更新包…".into());
            }
            if restart_gui {
                self.ota_restarting = true;
                let _ = live.tx.send(Command::OtaRestartGui);
                live.message = Some("正在重启并完成客户端更新…".into());
            }
            if let Some(offer) = download_gw {
                let _ = live.tx.send(Command::OtaDownloadGateway(offer));
                live.message = Some("正在下载并校验服务更新包…".into());
            }
            if restart_gw {
                let _ = live.tx.send(Command::OtaRestartGateway);
                live.message = Some("服务正在更新重启，连接将自动恢复…".into());
            }
        }
        if let Some(cmd) = copy_mgr_cmd {
            ui.copy_text(&cmd);
            self.push_toast("已复制更新命令到剪贴板", false);
        }
        if let Some(url) = open_url {
            open_external_url(&url);
        }
    }
}
