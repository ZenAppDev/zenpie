mod changelog;
mod links;
mod prefs;

use std::collections::BTreeSet;

use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, banner_card, c, dot, hairline_h, info_pill, label, mono_chip, padded_page,
    page_header_bar, scroll_column, status_pill, subtle_pill, surface_card, tonal_card, weight,
};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use changelog::{render_expand_toggle, render_notes_sections};

use super::about_notes::{ParsedReleaseNotes, parse_release_notes};
use super::{ZENPIE_HOMEPAGE_URL, open_external_url};
use crate::ui::update_dialog::{
    ota_download_progress, ota_external_manager, ota_previous_version,
    render_ota_external_manager_card, render_ota_progress_bar,
};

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

pub(super) fn about_card_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    right: impl FnOnce(&mut Ui<'_>),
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

fn about_meta_item(ui: &mut Ui<'_>, p: &Palette, title: &str, value: String) {
    ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
        label(ui, type_scale::CAPTION, p.text_tertiary, title).w_fill();
        label(ui, type_scale::SUB, p.text_primary, value)
            .font_weight(weight(500))
            .w_fill();
    });
}

fn release_tag_url(version: &str) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!("{ZENPIE_REPO_URL}/releases/tag/v{clean}")
}

impl ShellView {
    pub(super) fn live_about_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let about_slot = ui.local("settings-about-ui-state", || {
            std::sync::Arc::new(std::sync::Mutex::new(AboutUiState::default()))
        });
        let mut about_state = about_slot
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
        let is_prerelease = app_ver.contains('-');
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
        let platform_label = format!("{} · {}", os_name, std::env::consts::ARCH);
        let ota_status = self
            .live
            .as_ref()
            .and_then(|l| l.ota.as_ref())
            .map(|o| &o.status)
            .or(self.ota_disk_status.as_ref());
        let previous_version =
            ota_previous_version(ota_status).map(|v| v.trim_start_matches('v').to_string());
        let channel_is_prerelease = self
            .live
            .as_ref()
            .and_then(|l| l.ota.as_ref())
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
                            ui.row()
                                .size(60.0, 60.0)
                                .rounded(size::SHEET_RADIUS)
                                .bg(c(p.primary_container))
                                .center()
                                .show(|ui| {
                                    if let Some(bmp) = brand_bmp {
                                        ui.image(bmp).size(38.0, 38.0);
                                    } else {
                                        ui.icon(IconName::Sparkle)
                                            .size(28.0)
                                            .text_color(c(p.on_primary_container));
                                    }
                                });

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
                                    if is_prerelease {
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

            let meta_cols = if ui.window_size().0 < 1180.0 { 2 } else { 4 };
            ui.grid_cols(meta_cols).w_fill().gap(14.0).show(|ui| {
                about_meta_item(ui, &p, "运行平台", platform_label.clone());
                about_meta_item(
                    ui,
                    &p,
                    "本地服务",
                    daemon_ver
                        .as_ref()
                        .map(|v| format!("v{v}"))
                        .unwrap_or_else(|| "未连接".to_string()),
                );
                about_meta_item(
                    ui,
                    &p,
                    "更新通道",
                    if channel_is_prerelease {
                        "预发布通道".to_string()
                    } else {
                        "稳定版通道".to_string()
                    },
                );
                about_meta_item(
                    ui,
                    &p,
                    if previous_version.is_some() {
                        "上次升级自"
                    } else {
                        "开源许可"
                    },
                    previous_version
                        .as_ref()
                        .map(|v| format!("v{v}"))
                        .unwrap_or_else(|| "MIT License".to_string()),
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
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "正在连接本地服务，连接完成后可检查并管理软件更新。",
                )
                .w_fill();
            });
            return;
        };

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

        match &ota_state {
            UpdateState::Available(offer) => {
                about_state.cached_update_notes = Some((
                    offer.version.clone(),
                    offer.release_notes.clone(),
                    offer.notes_url.clone(),
                ));
            }
            UpdateState::Ready(prep)
                if prep.manifest.release_notes.is_some() || prep.manifest.notes_url.is_some() =>
            {
                about_state.cached_update_notes = Some((
                    prep.version.clone(),
                    prep.manifest.release_notes.clone(),
                    prep.manifest.notes_url.clone(),
                ));
            }
            _ => {}
        }

        let (st, status_title, status_desc, status_badge) = match &ota_state {
            UpdateState::Idle => (
                Status::Idle,
                "检查软件更新".to_string(),
                format!(
                    "当前版本 v{}，可手动检查官方新版本",
                    env!("CARGO_PKG_VERSION")
                ),
                None,
            ),
            UpdateState::Checking => (
                Status::Warn,
                "正在检查更新…".to_string(),
                if prefs.channel.allows_prereleases() {
                    "正在检查官方最新正式版与预发布版本".to_string()
                } else {
                    "正在检查官方最新稳定版本".to_string()
                },
                Some((Status::Warn, "检查中")),
            ),
            UpdateState::UpToDate => (
                Status::Ok,
                "已是最新版本".to_string(),
                format!("当前版本 v{} 已是官方最新版本", env!("CARGO_PKG_VERSION")),
                Some((Status::Ok, "已是最新")),
            ),
            UpdateState::Available(offer) => (
                Status::Ok,
                format!("发现新版本 v{}", offer.version),
                "查看下方更新内容，确认后即可下载升级".to_string(),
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
                format!("正在下载 v{version}"),
                "正在下载并校验更新包，请稍候".to_string(),
                Some((Status::Warn, "下载中")),
            ),
            UpdateState::Ready(prep) => (
                Status::Ok,
                format!("v{} 已准备就绪", prep.version),
                if prefs.auto_check && prefs.auto_apply_when_idle && !auto_disabled {
                    "更新包已下载并校验完成，将在网关空闲后自动重启更新（也可立即手动重启）"
                        .to_string()
                } else {
                    "更新包已下载并校验完成，重启即可生效".to_string()
                },
                Some((Status::Ok, "待重启生效")),
            ),
            UpdateState::Failed(err) => (
                Status::Error,
                "更新检查或下载失败".to_string(),
                err.to_string(),
                Some((Status::Error, "检查失败")),
            ),
        };

        let ota_status = live
            .ota
            .as_ref()
            .map(|o| &o.status)
            .or(self.ota_disk_status.as_ref());
        let offer_for = |ver: &str| {
            ota_status
                .and_then(|s| s.offer.as_ref())
                .filter(|o| o.version == ver)
        };
        let incoming_release: Option<IncomingReleaseView> = match &ota_state {
            UpdateState::Available(offer) => Some(IncomingReleaseView {
                version: offer.version.clone(),
                is_prerelease: offer.is_prerelease,
                is_ready: false,
                raw_notes: offer.release_notes.clone(),
                notes_url: offer.notes_url.clone(),
            }),
            UpdateState::Downloading { version } => {
                let cached = about_state
                    .cached_update_notes
                    .as_ref()
                    .filter(|(v, _, _)| v == version);
                let disk_offer = offer_for(version);
                Some(IncomingReleaseView {
                    version: version.clone(),
                    is_prerelease: version.contains('-'),
                    is_ready: false,
                    raw_notes: cached
                        .and_then(|(_, n, _)| n.clone())
                        .or_else(|| disk_offer.and_then(|o| o.release_notes.clone())),
                    notes_url: cached
                        .and_then(|(_, _, u)| u.clone())
                        .or_else(|| disk_offer.and_then(|o| o.notes_url.clone())),
                })
            }
            UpdateState::Ready(prep) => {
                let cached = about_state
                    .cached_update_notes
                    .as_ref()
                    .filter(|(v, _, _)| v == &prep.version);
                let disk_offer = offer_for(&prep.version);
                Some(IncomingReleaseView {
                    version: prep.version.clone(),
                    is_prerelease: prep.version.contains('-'),
                    is_ready: true,
                    raw_notes: prep
                        .manifest
                        .release_notes
                        .clone()
                        .or_else(|| cached.and_then(|(_, n, _)| n.clone()))
                        .or_else(|| disk_offer.and_then(|o| o.release_notes.clone())),
                    notes_url: prep
                        .manifest
                        .notes_url
                        .clone()
                        .or_else(|| cached.and_then(|(_, _, u)| u.clone()))
                        .or_else(|| disk_offer.and_then(|o| o.notes_url.clone())),
                })
            }
            _ => None,
        };
        let mut check_now = false;
        let mut download_offer: Option<ReleaseOffer> = None;
        let mut restart_apply = false;
        let mut open_url: Option<String> = None;
        let mut copy_mgr_cmd: Option<String> = None;
        let ext_manager = ota_external_manager(ota_status);
        let restarting = self.ota_restarting || crate::updater::is_ota_apply_in_progress();

        surface_card(ui, &p).p(20.0).gap(16.0).show(|ui| {
            about_card_header(ui, &p, IconName::Refresh, "软件更新", |ui| {
                if let Some((badge_st, badge_label)) = status_badge {
                    status_pill(ui, &p, badge_st, badge_label);
                } else {
                    mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
                }
            });

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.column().w_fill().min_w(240.0).gap(4.0).show(|ui| {
                        ui.row().items_center().gap(8.0).show(|ui| {
                            dot(ui, &p, st);
                            label(ui, type_scale::BODY, p.text_primary, &status_title)
                                .font_weight(weight(600))
                                .w_fill();
                        });
                        label(ui, type_scale::SUB, p.text_secondary, &status_desc).w_fill();
                    });

                    ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                        let has_primary_action = matches!(
                            ota_state,
                            UpdateState::Available(_) | UpdateState::Ready(_)
                        );
                        if has_primary_action {
                            if ui
                                .button("检查更新")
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
                                        format!("下载 v{}（预发布）", offer.version)
                                    } else {
                                        format!("立即下载 v{}", offer.version)
                                    };
                                    if ui.button(btn_text).primary().clicked() {
                                        download_offer = Some(offer.clone());
                                    }
                                }
                                UpdateState::Ready(_)
                                    if ui
                                        .button(if restarting {
                                            "正在重启更新…"
                                        } else {
                                            "立即重启更新"
                                        })
                                        .primary()
                                        .disabled(restarting)
                                        .clicked() =>
                                {
                                    restart_apply = true;
                                }
                                _ => {}
                            }
                        } else if ui
                            .button(if matches!(ota_state, UpdateState::Checking) {
                                "检查中…"
                            } else {
                                "检查更新"
                            })
                            .icon(IconName::Refresh)
                            .primary()
                            .disabled(is_busy)
                            .clicked()
                        {
                            check_now = true;
                        }
                    });
                });

            if let UpdateState::Downloading { version } = &ota_state {
                let (done, total) = ota_download_progress(ota_status, version);
                render_ota_progress_bar(ui, &p, done, total);
            }

            if let Some(mgr) = ext_manager {
                copy_mgr_cmd = render_ota_external_manager_card(ui, &p, mgr);
            }

            if auto_disabled {
                banner_card(
                    ui,
                    &p,
                    Status::Warn,
                    IconName::Warning,
                    "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
                    |_| {},
                );
            }

            if let Some(IncomingReleaseView {
                version: ver,
                is_prerelease: is_pre,
                is_ready,
                raw_notes,
                notes_url,
            }) = incoming_release
            {
                about_state.ensure_incoming_notes(raw_notes.as_deref());
                let parsed = &about_state.parsed_incoming;
                let mut incoming_expanded = about_state.incoming_notes_expanded;
                let target_url = notes_url
                    .or_else(|| parsed.full_changelog_url.clone())
                    .unwrap_or_else(|| release_tag_url(&ver));
                tonal_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .show(|ui| {
                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                ui.icon(IconName::Sparkle)
                                    .size(14.0)
                                    .text_color(c(p.accent_text));
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    if is_ready {
                                        format!("待应用版本 v{ver} 更新内容")
                                    } else {
                                        format!("新版本 v{ver} 更新内容")
                                    },
                                )
                                .font_weight(weight(600));
                                if is_pre {
                                    info_pill(ui, &p, "预发布");
                                }
                            });

                            if ui
                                .button("在 GitHub 查看")
                                .icon(IconName::ExternalLink)
                                .ghost()
                                .clicked()
                            {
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
                        let limit = if incoming_expanded {
                            None
                        } else {
                            Some(DEFAULT_INCOMING_PREVIEW_ITEMS)
                        };
                        render_notes_sections(ui, &p, &parsed.sections, limit);
                        let total = parsed.total_items();
                        if total > DEFAULT_INCOMING_PREVIEW_ITEMS
                            || parsed.full_changelog_url.is_some()
                        {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    render_expand_toggle(
                                        ui,
                                        &mut incoming_expanded,
                                        total,
                                        DEFAULT_INCOMING_PREVIEW_ITEMS,
                                    );
                                    if let Some(cmp_url) = &parsed.full_changelog_url
                                        && ui
                                            .button("查看完整代码对比")
                                            .icon(IconName::GitBranch)
                                            .ghost()
                                            .clicked()
                                    {
                                        open_url = Some(cmp_url.clone());
                                    }
                                });
                        }
                    }
                });
                about_state.incoming_notes_expanded = incoming_expanded;
            }
        });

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
            self.ota_restarting = true;
            let _ = live.tx.send(Command::OtaRestartAndApply);
            live.message = Some("正在重启并完成更新…".into());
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
