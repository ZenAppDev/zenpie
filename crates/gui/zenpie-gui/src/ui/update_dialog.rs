use crate::model::pages::Status;
use crate::model::plugins::{InstalledPluginRow, PluginHost};
use crate::model::session::{Command, OtaSnapshot};
use crate::model::shell::{PageId, PluginSection, SettingsSection};
use crate::model::tokens::{Palette, size, type_scale};
use crate::model::util::{
    ExternalPackageManager, OtaPhase, OtaStatus, ReleaseOffer, UpdateChannel, UpdateState,
};
use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;
use zenpie_api::PluginUpdateStatus;

use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, banner_card, c, dot, hairline_h, info_pill, label, modal_footer_bar,
    modal_header_bar, modal_window_sized, mono_chip, scroll_column, status_pill, subtle_pill,
    surface_card, tonal_card, weight,
};
use crate::ui::motion::modal_progress;
use crate::ui::settings::about_notes::parse_release_notes;
use crate::ui::state::{OTA_CHECKING_MESSAGE, OTA_DOWNLOADING_MESSAGE, format_bytes};

pub(super) struct TopbarUpdatePill {
    pub(super) label: String,
    pub(super) status: Status,
    pub(super) primary: bool,
    pub(super) tooltip: String,
    pub(super) locked_remote: bool,
}

impl TopbarUpdatePill {
    fn new(
        label: impl Into<String>,
        status: Status,
        primary: bool,
        tooltip: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            status,
            primary,
            tooltip: tooltip.into(),
            locked_remote: false,
        }
    }
}

pub(super) fn ota_download_progress(
    ota_disk: Option<&OtaStatus>,
    version: &str,
) -> (u64, Option<u64>) {
    let Some(status) = ota_disk else {
        return (0, None);
    };
    if let OtaPhase::Downloading {
        version: ref active,
        downloaded_bytes,
        total_bytes,
    } = status.phase
        && active == version
    {
        return (downloaded_bytes, total_bytes);
    }
    if status.downloaded_bytes > 0 && status.offer.as_ref().is_some_and(|o| o.version == version) {
        (status.downloaded_bytes, status.total_bytes)
    } else {
        (0, None)
    }
}

pub(super) fn ota_external_manager(ota_disk: Option<&OtaStatus>) -> Option<ExternalPackageManager> {
    match ota_disk.map(|s| &s.phase) {
        Some(OtaPhase::ManagedExternally { manager }) => Some(*manager),
        _ => None,
    }
}

pub(super) fn ota_previous_version(ota_disk: Option<&OtaStatus>) -> Option<&str> {
    ota_disk
        .and_then(|s| s.previous_version.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.trim_start_matches('v') != env!("CARGO_PKG_VERSION"))
}

fn single_ota_pill(snap: &OtaSnapshot, prefix: &str, restarting: bool) -> Option<TopbarUpdatePill> {
    let ota_disk = Some(&snap.status);
    match &snap.state {
        UpdateState::Ready(prep) => {
            let lbl = if restarting {
                format!("正在重启{prefix}…")
            } else {
                format!("重启更新{prefix} v{}", prep.version)
            };
            Some(TopbarUpdatePill::new(
                lbl,
                Status::Ok,
                true,
                format!(
                    "{prefix} v{} 已准备就绪，点击查看详情或立即重启更新",
                    prep.version
                ),
            ))
        }
        UpdateState::Downloading { version } => {
            let (done, total) = ota_download_progress(ota_disk, version);
            let lbl = match total {
                Some(t) if t > 0 => format!(
                    "下载{prefix} {}%",
                    ((done.saturating_mul(100)) / t).min(100)
                ),
                _ => format!("下载{prefix} v{version}…"),
            };
            Some(TopbarUpdatePill::new(
                lbl,
                Status::Idle,
                true,
                format!("正在后台下载{prefix} v{version}"),
            ))
        }
        UpdateState::Applying { version } => Some(TopbarUpdatePill::new(
            format!("{prefix}更新重启中…"),
            Status::Warn,
            true,
            format!("正在应用{prefix} v{version} 更新并重启"),
        )),
        UpdateState::Available(offer) => Some(TopbarUpdatePill::new(
            format!("{prefix}可更新 v{}", offer.version),
            Status::Idle,
            true,
            format!("发现{prefix}新版本 v{}，点击查看更新内容", offer.version),
        )),
        UpdateState::Checking => Some(TopbarUpdatePill::new(
            "检查更新中…",
            Status::Idle,
            false,
            "正在检查新版本",
        )),
        UpdateState::Failed(_) => Some(if let Some(mgr) = ota_external_manager(ota_disk) {
            TopbarUpdatePill::new(
                format!("{} 托管更新", mgr.display_name()),
                Status::Warn,
                false,
                format!("请使用 {} 更新{prefix}", mgr.upgrade_command()),
            )
        } else {
            TopbarUpdatePill::new(
                format!("{prefix}更新失败"),
                Status::Warn,
                false,
                format!("{prefix}更新遇到问题，点击查看详情并重试"),
            )
        }),
        UpdateState::Idle | UpdateState::UpToDate => None,
    }
}

pub(super) fn topbar_update_pill(
    gui_ota: Option<&OtaSnapshot>,
    gateway_ota: Option<&OtaSnapshot>,
    ota_hint: Option<&str>,
    ota_restarting: bool,
    plugin_updates: usize,
) -> Option<TopbarUpdatePill> {
    let gui_has = gui_ota.is_some_and(OtaSnapshot::has_pending_or_available);
    let gw_has = gateway_ota.is_some_and(OtaSnapshot::has_pending_or_available);
    if gui_has && gw_has {
        return Some(TopbarUpdatePill::new(
            "客户端与服务可更新",
            Status::Ok,
            true,
            "桌面客户端与当前连接的服务均有可用更新，点击查看详情",
        ));
    }
    if let Some(pill) = gui_ota.and_then(|s| single_ota_pill(s, "客户端", ota_restarting)) {
        return Some(pill);
    }
    if let Some(pill) = gateway_ota.and_then(|s| single_ota_pill(s, "服务", false)) {
        return Some(pill);
    }
    if let Some(hint) = ota_hint {
        return Some(TopbarUpdatePill::new(
            hint,
            Status::Idle,
            true,
            "点击查看软件与插件更新",
        ));
    }
    (plugin_updates > 0).then(|| {
        TopbarUpdatePill::new(
            format!("{plugin_updates} 个插件可更新"),
            Status::Idle,
            true,
            "点击查看可更新插件并一键升级",
        )
    })
}

pub(super) fn render_ota_external_manager_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    mgr: ExternalPackageManager,
) -> Option<String> {
    let mut copied = None;
    tonal_card(ui, p).p(12.0).gap(8.0).show(|ui| {
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            format!(
                "当前安装由 {} 托管，请通过包管理器升级：",
                mgr.display_name()
            ),
        )
        .w_fill();
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                mono_chip(ui, p, mgr.upgrade_command());
                if ui.button("复制命令").outline().clicked() {
                    copied = Some(mgr.upgrade_command().to_string());
                }
            });
    });
    copied
}

pub(super) fn render_ota_progress_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    downloaded: u64,
    total: Option<u64>,
) {
    let ratio = total
        .filter(|&t| t > 0)
        .map(|t| (downloaded as f64 / t as f64).clamp(0.0, 1.0) as f32);
    let summary = match total {
        Some(t) if t > 0 => format!(
            "{} / {} ({}%)",
            format_bytes(downloaded),
            format_bytes(t),
            ((downloaded.saturating_mul(100)) / t).min(100)
        ),
        _ if downloaded > 0 => format!("已下载 {}", format_bytes(downloaded)),
        _ => "正在准备下载…".into(),
    };
    let (track_bg, fill_bg) = (c(p.surface_container_high), c(p.accent));
    ui.column().w_fill().gap(6.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                label(ui, type_scale::CAPTION, p.text_secondary, "下载进度");
                label(ui, type_scale::CAPTION, p.text_secondary, summary)
                    .mono()
                    .tabular_nums(true);
            });
        ui.row().w_fill().h(6.0).show(|ui| {
            ui.canvas(Sizing::FILL, Sizing::FILL)
                .pointer_events_none()
                .paint(move |painter| {
                    let (w, h) = painter.size();
                    if w <= 1.0 || h <= 1.0 {
                        return;
                    }
                    let r = h * 0.5;
                    painter.rounded(Rect::new(0.0, 0.0, w, h), r, track_bg);
                    let fill_w = ratio.map_or((w * 0.28).max(24.0).min(w), |v| {
                        (w * v).max(if v > 0.0 { h } else { 0.0 }).min(w)
                    });
                    if fill_w > 0.0 {
                        painter.rounded(Rect::new(0.0, 0.0, fill_w, h), r, fill_bg);
                    }
                });
        });
    });
}

fn plugin_row_available_version(row: &InstalledPluginRow) -> Option<&str> {
    if row.pinned {
        return None;
    }
    match row.update.as_ref() {
        Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) => Some(latest.as_str()),
        _ => None,
    }
}

fn plugin_row_requires_review(row: &InstalledPluginRow) -> bool {
    row.host == PluginHost::Local
        || !row.kind.eq_ignore_ascii_case("wasm")
        || !row.pending_reasons.is_empty()
}

fn status_line(
    ui: &mut Ui<'_>,
    p: &Palette,
    status: Status,
    fg: u32,
    text: impl std::fmt::Display,
) {
    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
        dot(ui, p, status);
        label(ui, type_scale::SUB, fg, text).w_fill();
    });
}

fn render_compact_notes_preview(ui: &mut Ui<'_>, p: &Palette, raw_notes: Option<&str>) {
    let Some(raw) = raw_notes.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let parsed = parse_release_notes(raw);
    let highlights: Vec<&str> = parsed
        .sections
        .iter()
        .flat_map(|sec| sec.items.iter().map(String::as_str))
        .take(3)
        .collect();
    if highlights.is_empty() {
        return;
    }
    tonal_card(ui, p).p(12.0).gap(6.0).show(|ui| {
        label(ui, type_scale::CAPTION, p.text_tertiary, "更新亮点").font_weight(weight(600));
        for item in highlights {
            ui.row().w_fill().items_start().gap(6.0).show(|ui| {
                label(ui, type_scale::CAPTION, p.accent_text, "•");
                label(ui, type_scale::SUB, p.text_secondary, item)
                    .w_fill()
                    .line_clamp(2);
            });
        }
    });
}

enum TargetOtaAction {
    Check,
    Download(ReleaseOffer),
    Restart,
    CopyCmd(String),
}

struct OtaTargetCardSpec<'a> {
    title: &'a str,
    version_badge: Option<&'a str>,
    snap: Option<&'a OtaSnapshot>,
    restarting: bool,
    empty_notice: Option<&'a str>,
    is_gateway: bool,
}

fn render_ota_target_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: OtaTargetCardSpec<'_>,
) -> Option<TargetOtaAction> {
    let OtaTargetCardSpec {
        title,
        version_badge,
        snap,
        restarting,
        empty_notice,
        is_gateway,
    } = spec;
    let mut action = None;
    let ota_status = snap.map(|s| &s.status);
    let prev_version = if is_gateway {
        None
    } else {
        ota_previous_version(ota_status)
    };
    let ext_manager = ota_external_manager(ota_status);
    let ota_state = snap.map(|s| s.state.clone()).unwrap_or(UpdateState::Idle);

    surface_card(ui, p).p(16.0).gap(12.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                ui.row().items_center().gap(7.0).show(|ui| {
                    ui.icon(if is_gateway {
                        IconName::Server
                    } else {
                        IconName::Sparkle
                    })
                    .size(14.0)
                    .text_color(c(p.accent_text));
                    label(ui, type_scale::GROUP, p.text_primary, title);
                });
                ui.row().items_center().gap(6.0).show(|ui| {
                    if let Some(ver) = version_badge {
                        mono_chip(ui, p, format!("v{}", ver.trim_start_matches('v')));
                    }
                    if let Some(prev) = prev_version {
                        subtle_pill(
                            ui,
                            p,
                            format!("已从 v{} 升级", prev.trim_start_matches('v')),
                        );
                    }
                });
            });

        if let Some(notice) = empty_notice {
            label(ui, type_scale::SUB, p.text_secondary, notice).w_fill();
            return;
        }
        if let Some(mgr) = ext_manager {
            if let Some(cmd) = render_ota_external_manager_card(ui, p, mgr) {
                action = Some(TargetOtaAction::CopyCmd(cmd));
            }
            return;
        }

        let offer_notes = |ver: &str| {
            ota_status
                .and_then(|s| s.offer.as_ref())
                .filter(|o| o.version == ver)
                .and_then(|o| o.release_notes.as_deref())
        };
        match &ota_state {
            UpdateState::Ready(prep) => {
                let msg = if is_gateway {
                    format!(
                        "v{} 已下载校验就绪，重启服务后生效（客户端无需退出）",
                        prep.version
                    )
                } else {
                    format!("v{} 已下载校验就绪，重启客户端后生效", prep.version)
                };
                status_line(ui, p, Status::Ok, p.text_primary, msg);
                render_compact_notes_preview(
                    ui,
                    p,
                    prep.manifest
                        .release_notes
                        .as_deref()
                        .or_else(|| offer_notes(&prep.version)),
                );
                let btn_lbl = if restarting {
                    "正在重启更新…"
                } else if is_gateway {
                    "重启并更新服务"
                } else {
                    "重启并更新客户端"
                };
                if ui.button(btn_lbl).primary().disabled(restarting).clicked() {
                    action = Some(TargetOtaAction::Restart);
                }
            }
            UpdateState::Downloading { version } => {
                let (done, total) = ota_download_progress(ota_status, version);
                status_line(
                    ui,
                    p,
                    Status::Idle,
                    p.text_primary,
                    format!("正在下载 v{version}…"),
                );
                render_ota_progress_bar(ui, p, done, total);
                render_compact_notes_preview(ui, p, offer_notes(version));
            }
            UpdateState::Available(offer) => {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .show(|ui| {
                        dot(ui, p, Status::Ok);
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            format!("发现新版本 v{}", offer.version),
                        );
                        if offer.is_prerelease {
                            info_pill(ui, p, "预发布");
                        }
                    });
                render_compact_notes_preview(ui, p, offer.release_notes.as_deref());
                let btn_lbl = if is_gateway {
                    "下载并更新服务"
                } else {
                    "下载并更新客户端"
                };
                if ui.button(btn_lbl).primary().clicked() {
                    action = Some(TargetOtaAction::Download(offer.clone()));
                }
            }
            UpdateState::Applying { version } => status_line(
                ui,
                p,
                Status::Warn,
                p.text_primary,
                if is_gateway {
                    format!("服务正在更新重启至 v{version}，连接将自动恢复…")
                } else {
                    format!("正在应用客户端 v{version} 更新并重启，请稍候…")
                },
            ),
            UpdateState::Checking => status_line(
                ui,
                p,
                Status::Idle,
                p.text_secondary,
                "正在连接更新源检查新版本…",
            ),
            UpdateState::Failed(err) => {
                status_line(ui, p, Status::Error, p.error, err);
                if ui
                    .button("重试检查")
                    .icon(IconName::Refresh)
                    .outline()
                    .clicked()
                {
                    action = Some(TargetOtaAction::Check);
                }
            }
            UpdateState::Idle | UpdateState::UpToDate => {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.row().items_center().gap(8.0).show(|ui| {
                            dot(ui, p, Status::Ok);
                            label(ui, type_scale::SUB, p.text_secondary, "当前已是最新版本");
                        });
                        if ui
                            .button("检查更新")
                            .icon(IconName::Refresh)
                            .outline()
                            .clicked()
                        {
                            action = Some(TargetOtaAction::Check);
                        }
                    });
            }
        }
    });
    action
}

impl ShellView {
    pub(super) fn ota_workspace_banner(&mut self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let ota_restarting =
            self.ota_restarting || crate::model::updater::is_ota_apply_in_progress();
        let can_both = live.can_apply_both_updates();
        let gui_ota = live.gui_ota.as_ref();
        let gw_ota = live.gateway_ota.as_ref();

        enum BannerAction {
            ApplyBoth,
            RestartGui,
            RestartGateway,
            OpenDialog,
        }

        let (dismiss_key, status, icon, message, primary_label, act) = if can_both
            && !ota_restarting
            && (matches!(gui_ota.map(|o| &o.state), Some(UpdateState::Ready(_)))
                || matches!(gw_ota.map(|o| &o.state), Some(UpdateState::Ready(_))))
        {
            (
                "ready:both".to_string(),
                Status::Ok,
                IconName::Sparkle,
                "桌面客户端与本地服务均有更新可用，可一键一起完成更新。".to_string(),
                "一键一起更新",
                BannerAction::ApplyBoth,
            )
        } else if let Some(UpdateState::Ready(prep)) = gui_ota.map(|o| &o.state)
            && !ota_restarting
        {
            (
                format!("gui-ready:{}", prep.version),
                Status::Ok,
                IconName::Sparkle,
                format!(
                    "桌面客户端 v{} 更新已校验就绪，重启后立即生效。",
                    prep.version
                ),
                "重启更新客户端",
                BannerAction::RestartGui,
            )
        } else if let Some(UpdateState::Applying { version }) = gw_ota.map(|o| &o.state) {
            (
                format!("gw-applying:{version}"),
                Status::Warn,
                IconName::Refresh,
                format!("服务正在更新重启至 v{version}，连接将自动恢复…"),
                "查看详情",
                BannerAction::OpenDialog,
            )
        } else if let Some(UpdateState::Ready(prep)) = gw_ota.map(|o| &o.state) {
            (
                format!("gw-ready:{}", prep.version),
                Status::Ok,
                IconName::Server,
                format!(
                    "当前连接的服务 v{} 更新已校验就绪，重启服务后立即生效。",
                    prep.version
                ),
                "重启更新服务",
                BannerAction::RestartGateway,
            )
        } else if let Some(UpdateState::Failed(err)) = gui_ota.map(|o| &o.state)
            && ota_external_manager(gui_ota.map(|o| &o.status)).is_none()
        {
            (
                format!("gui-failed:{err}"),
                Status::Warn,
                IconName::Warning,
                format!("桌面客户端更新失败：{err}"),
                "查看详情",
                BannerAction::OpenDialog,
            )
        } else if let Some(UpdateState::Failed(err)) = gw_ota.map(|o| &o.state)
            && ota_external_manager(gw_ota.map(|o| &o.status)).is_none()
        {
            (
                format!("gw-failed:{err}"),
                Status::Warn,
                IconName::Warning,
                format!("服务更新失败：{err}"),
                "查看详情",
                BannerAction::OpenDialog,
            )
        } else {
            return;
        };

        if self.ota_banner_dismissed_key.as_deref() == Some(dismiss_key.as_str()) {
            return;
        }
        let p = *self.palette();
        let (mut primary_clicked, mut open_dialog, mut dismiss) = (false, false, false);
        let show_detail_btn = !matches!(act, BannerAction::OpenDialog);
        ui.row()
            .w_fill()
            .px(size::CONTENT_PAD.1)
            .pt(12.0)
            .show(|ui| {
                banner_card(ui, &p, status, icon, &message, |ui| {
                    primary_clicked |= ui.button(primary_label).primary().clicked();
                    if show_detail_btn {
                        open_dialog |= ui.button("详情").outline().clicked();
                    }
                    dismiss = ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .ghost()
                        .icon_only()
                        .tooltip("暂不提醒")
                        .clicked();
                });
            });
        if dismiss {
            self.ota_banner_dismissed_key = Some(dismiss_key);
        }
        if open_dialog {
            self.update_dialog_open = true;
        }
        if primary_clicked {
            match act {
                BannerAction::ApplyBoth => {
                    if let Some(live) = &mut self.live {
                        self.ota_restarting = true;
                        let _ = live.tx.send(Command::OtaApplyBoth);
                        live.message = Some("正在同时更新客户端与本地服务…".into());
                    }
                }
                BannerAction::RestartGui => {
                    if let Some(live) = &mut self.live {
                        self.ota_restarting = true;
                        let _ = live.tx.send(Command::OtaRestartGui);
                        live.message = Some("正在重启并完成客户端更新…".into());
                    }
                }
                BannerAction::RestartGateway => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaRestartGateway);
                        live.message = Some("服务正在更新重启，连接将自动恢复…".into());
                    }
                }
                BannerAction::OpenDialog => self.update_dialog_open = true,
            }
        }
    }

    pub(super) fn update_dialog_overlay(&mut self, ui: &mut Ui<'_>) {
        let progress = modal_progress(
            ui,
            "update-dialog",
            self.update_dialog_open,
            self.reduce_motion,
        );
        if !self.update_dialog_open && progress <= 0.01 {
            return;
        }
        let p = *self.palette();
        let gui_snap = self.live.as_ref().and_then(|l| l.gui_ota.clone());
        let gw_snap = self.live.as_ref().and_then(|l| l.gateway_ota.clone());
        let can_apply_both = self
            .live
            .as_ref()
            .is_some_and(|l| l.can_apply_both_updates());
        let gw_connected = self
            .live
            .as_ref()
            .is_some_and(|l| l.active_connection().is_online());
        let gw_version = self.live.as_ref().and_then(|l| {
            l.overview
                .as_ref()
                .map(|o| o.status.version.clone())
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    l.active_workspace
                        .is_local()
                        .then(|| l.local_version.clone())
                        .flatten()
                })
        });
        let gw_title = if self.is_remote_workspace() {
            "当前远程服务 (zenpie)"
        } else {
            "本地服务 (zenpie)"
        };
        let channel = gui_snap
            .as_ref()
            .or(gw_snap.as_ref())
            .map(|o| o.prefs.channel)
            .unwrap_or(UpdateChannel::Stable);
        let ota_restarting =
            self.ota_restarting || crate::model::updater::is_ota_apply_in_progress();
        let batch_updating = self.live.as_ref().is_some_and(|l| l.batch_updating_plugins);
        let updatable: Vec<(String, String, String, bool)> = self
            .live
            .as_ref()
            .and_then(|l| l.local_plugins.as_ref())
            .map(|lp| {
                lp.installed
                    .iter()
                    .filter_map(|row| {
                        Some((
                            row.name.clone(),
                            row.version.clone(),
                            plugin_row_available_version(row)?.to_string(),
                            plugin_row_requires_review(row),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let safe_count = updatable.iter().filter(|(_, _, _, r)| !r).count();
        let review_count = updatable.len() - safe_count;

        let (
            mut close_now,
            mut check_all,
            mut apply_both,
            mut apply_safe,
            mut goto_plugins,
            mut goto_about,
        ) = (false, false, false, false, false, false);
        let mut gui_action = None;
        let mut gw_action = None;
        let subtitle = format!(
            "客户端 v{} · {}",
            env!("CARGO_PKG_VERSION"),
            match channel {
                UpdateChannel::Stable => "稳定版通道",
                UpdateChannel::Prerelease => "预发布通道",
            }
        );

        let modal =
            modal_window_sized(ui, &p, size::MODAL_COMPACT_W, 600.0, progress, true, |ui| {
                close_now |= modal_header_bar(ui, &p, "软件与插件更新", Some(&subtitle)).clicked();
                scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
                    if can_apply_both {
                        banner_card(
                            ui,
                            &p,
                            Status::Ok,
                            IconName::Sparkle,
                            "桌面客户端与本地服务均有可用更新，可一键一起更新。",
                            |ui| {
                                apply_both |= ui
                                    .button(if ota_restarting {
                                        "正在一起更新…"
                                    } else {
                                        "一键一起更新"
                                    })
                                    .primary()
                                    .disabled(ota_restarting)
                                    .clicked();
                            },
                        );
                    }

                    gui_action = render_ota_target_card(
                        ui,
                        &p,
                        OtaTargetCardSpec {
                            title: "桌面客户端 (zenpie-gui)",
                            version_badge: Some(env!("CARGO_PKG_VERSION")),
                            snap: gui_snap.as_ref(),
                            restarting: ota_restarting,
                            empty_notice: None,
                            is_gateway: false,
                        },
                    );

                    gw_action = render_ota_target_card(
                        ui,
                        &p,
                        OtaTargetCardSpec {
                            title: gw_title,
                            version_badge: gw_version.as_deref(),
                            snap: gw_snap.as_ref(),
                            restarting: false,
                            empty_notice: (!gw_connected)
                                .then_some("尚未连接到运行中的服务，连接后可检查并更新服务。"),
                            is_gateway: true,
                        },
                    );

                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "扩展插件更新");
                                if updatable.is_empty() {
                                    status_pill(ui, &p, Status::Ok, "全部最新");
                                } else {
                                    info_pill(ui, &p, format!("{} 项可更新", updatable.len()));
                                }
                            });
                        if updatable.is_empty() {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "所有已安装插件均为最新版本。",
                                    )
                                    .w_fill();
                                    goto_plugins |= ui.button("管理插件").ghost().clicked();
                                });
                        } else {
                            ui.column().w_fill().gap(8.0).show(|ui| {
                                for (idx, (name, cur, latest, review)) in
                                    updatable.iter().take(4).enumerate()
                                {
                                    if idx > 0 {
                                        hairline_h(ui, &p);
                                    }
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .gap(8.0)
                                        .show(|ui| {
                                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                                label(ui, type_scale::BODY, p.text_primary, name)
                                                    .font_weight(weight(500))
                                                    .truncate();
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_tertiary,
                                                    format!("v{cur} -> v{latest}"),
                                                )
                                                .mono()
                                                .tabular_nums(true);
                                            });
                                            if *review {
                                                status_pill(ui, &p, Status::Warn, "需确认权限");
                                            } else {
                                                subtle_pill(ui, &p, "安全更新");
                                            }
                                        });
                                }
                                if updatable.len() > 4 {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!("另有 {} 项插件可更新…", updatable.len() - 4),
                                    );
                                }
                            });
                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                if safe_count > 0 {
                                    let btn_lbl = if batch_updating {
                                        "正在更新安全插件…".into()
                                    } else {
                                        format!("一键更新安全插件 ({safe_count})")
                                    };
                                    apply_safe |= ui
                                        .button(btn_lbl)
                                        .primary()
                                        .disabled(batch_updating)
                                        .clicked();
                                }
                                if review_count > 0 || safe_count == 0 {
                                    goto_plugins |= ui.button("前往插件页确认").outline().clicked();
                                }
                            });
                        }
                    });
                });
                modal_footer_bar(ui, &p, |ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                check_all |= ui
                                    .button("全部检查")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .clicked();
                                goto_about |= ui.button("更新设置与版本历史").ghost().clicked();
                            });
                            close_now |= ui.button("关闭").outline().clicked();
                        });
                });
            });

        if modal.should_close() || close_now {
            self.update_dialog_open = false;
        }
        if check_all && let Some(live) = &mut self.live {
            let _ = live.tx.send(Command::OtaCheck);
            live.message = Some(OTA_CHECKING_MESSAGE.into());
        }
        if apply_both && let Some(live) = &mut self.live {
            self.ota_restarting = true;
            let _ = live.tx.send(Command::OtaApplyBoth);
            live.message = Some("正在同时更新客户端与本地服务…".into());
        }
        if let Some(act) = gui_action {
            match act {
                TargetOtaAction::Check => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaCheckGui);
                        live.message = Some(OTA_CHECKING_MESSAGE.into());
                    }
                }
                TargetOtaAction::Download(offer) => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaDownloadGui(offer));
                        live.message = Some(OTA_DOWNLOADING_MESSAGE.into());
                    }
                }
                TargetOtaAction::Restart => {
                    if let Some(live) = &mut self.live {
                        self.ota_restarting = true;
                        let _ = live.tx.send(Command::OtaRestartGui);
                        live.message = Some("正在重启并完成客户端更新…".into());
                    }
                }
                TargetOtaAction::CopyCmd(cmd) => {
                    ui.copy_text(&cmd);
                    self.push_toast("已复制更新命令到剪贴板", false);
                }
            }
        }
        if let Some(act) = gw_action {
            match act {
                TargetOtaAction::Check => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaCheckGateway);
                        live.message = Some(OTA_CHECKING_MESSAGE.into());
                    }
                }
                TargetOtaAction::Download(offer) => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaDownloadGateway(offer));
                        live.message = Some(OTA_DOWNLOADING_MESSAGE.into());
                    }
                }
                TargetOtaAction::Restart => {
                    if let Some(live) = &mut self.live {
                        let _ = live.tx.send(Command::OtaRestartGateway);
                        live.message = Some("服务正在更新重启，连接将自动恢复…".into());
                    }
                }
                TargetOtaAction::CopyCmd(cmd) => {
                    ui.copy_text(&cmd);
                    self.push_toast("已复制更新命令到剪贴板", false);
                }
            }
        }
        if apply_safe && let Some(live) = &mut self.live {
            live.batch_updating_plugins = true;
            let _ = live.tx.send(Command::ApplySafePluginUpdates);
        }
        if goto_plugins {
            self.update_dialog_open = false;
            if let Some(live) = &mut self.live {
                live.plugin_section = PluginSection::Installed;
            }
            self.goto(PageId::Plugins);
        }
        if goto_about {
            self.update_dialog_open = false;
            self.goto(PageId::Settings(SettingsSection::About));
        }
    }
}
