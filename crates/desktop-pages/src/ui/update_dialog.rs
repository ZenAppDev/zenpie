use std::time::{Duration, Instant};

use cpui::{Rect, Sizing, Ui};
use cpui_icons::IconName;
use zenpie_api::PluginUpdateStatus;
use zenpie_x::ota::{
    ExternalPackageManager, OtaPhase, OtaStatus, ReleaseOffer, UpdateChannel, UpdateState,
};

use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::session::{Command, OtaSnapshot};
use crate::shell::{PageId, PluginSection, SettingsSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, banner_card, c, dot, hairline_h, info_pill, label, modal_footer_bar,
    modal_header_bar, modal_window_sized, mono_chip, scroll_column, status_pill, subtle_pill,
    surface_card, tonal_card, weight,
};
use crate::ui::motion::modal_progress;
use crate::ui::settings::about_notes::parse_release_notes;
use crate::ui::state::{OTA_CHECKING_MESSAGE, OTA_DOWNLOADING_MESSAGE, format_bytes};

const DISK_STATUS_POLL_INTERVAL: Duration = Duration::from_millis(400);

pub(super) struct TopbarUpdatePill {
    pub(super) label: String,
    pub(super) status: Status,
    pub(super) primary: bool,
    pub(super) tooltip: String,
    pub(super) locked_remote: bool,
}

pub(super) fn ota_download_progress(
    ota_disk: Option<&OtaStatus>,
    version: &str,
) -> (u64, Option<u64>) {
    let Some(status) = ota_disk else {
        return (0, None);
    };
    if let OtaPhase::Downloading {
        version: ref active_ver,
        downloaded_bytes,
        total_bytes,
    } = status.phase
        && active_ver == version
    {
        return (downloaded_bytes, total_bytes);
    }
    if status.downloaded_bytes > 0 {
        return (status.downloaded_bytes, status.total_bytes);
    }
    (0, None)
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

pub(super) fn topbar_update_pill(
    ota: Option<&OtaSnapshot>,
    ota_hint: Option<&str>,
    ota_disk: Option<&OtaStatus>,
    ota_restarting: bool,
    plugin_updates: usize,
    is_remote: bool,
) -> Option<TopbarUpdatePill> {
    if is_remote {
        if let Some(hint) = ota_hint {
            return Some(TopbarUpdatePill {
                label: hint.to_string(),
                status: Status::Idle,
                primary: false,
                tooltip: "仅限本地实例".into(),
                locked_remote: true,
            });
        }
        return None;
    }

    if let Some(snap) = ota {
        match &snap.state {
            UpdateState::Ready(prep) => {
                let label = if ota_restarting {
                    "正在重启更新…".into()
                } else {
                    format!("重启更新 v{}", prep.version)
                };
                return Some(TopbarUpdatePill {
                    label,
                    status: Status::Ok,
                    primary: true,
                    tooltip: format!(
                        "ZenPie v{} 已准备就绪，点击查看详情或立即重启更新",
                        prep.version
                    ),
                    locked_remote: false,
                });
            }
            UpdateState::Downloading { version } => {
                let (done, total) = ota_download_progress(ota_disk, version);
                let label = match total {
                    Some(t) if t > 0 => {
                        let pct = ((done.saturating_mul(100)) / t).min(100);
                        format!("下载更新 {pct}%")
                    }
                    _ => format!("下载 v{version}…"),
                };
                return Some(TopbarUpdatePill {
                    label,
                    status: Status::Idle,
                    primary: true,
                    tooltip: format!("正在后台下载 ZenPie v{version}"),
                    locked_remote: false,
                });
            }
            UpdateState::Available(offer) => {
                return Some(TopbarUpdatePill {
                    label: format!("更新可用 v{}", offer.version),
                    status: Status::Idle,
                    primary: true,
                    tooltip: format!("发现新版本 v{}，点击查看更新内容", offer.version),
                    locked_remote: false,
                });
            }
            UpdateState::Checking => {
                return Some(TopbarUpdatePill {
                    label: "检查更新中…".into(),
                    status: Status::Idle,
                    primary: false,
                    tooltip: "正在检查新版本".into(),
                    locked_remote: false,
                });
            }
            UpdateState::Failed(_) => {
                if let Some(mgr) = ota_external_manager(ota_disk) {
                    return Some(TopbarUpdatePill {
                        label: format!("{} 托管更新", mgr.display_name()),
                        status: Status::Warn,
                        primary: false,
                        tooltip: format!("请使用 {} 更新客户端", mgr.upgrade_command()),
                        locked_remote: false,
                    });
                }
                return Some(TopbarUpdatePill {
                    label: "更新检查失败".into(),
                    status: Status::Warn,
                    primary: false,
                    tooltip: "软件更新遇到问题，点击查看详情并重试".into(),
                    locked_remote: false,
                });
            }
            UpdateState::Idle | UpdateState::UpToDate => {}
        }
    }

    if let Some(hint) = ota_hint {
        return Some(TopbarUpdatePill {
            label: hint.to_string(),
            status: Status::Idle,
            primary: true,
            tooltip: "点击查看软件与插件更新".into(),
            locked_remote: false,
        });
    }

    if plugin_updates > 0 {
        return Some(TopbarUpdatePill {
            label: format!("{plugin_updates} 个插件可更新"),
            status: Status::Idle,
            primary: true,
            tooltip: "点击查看可更新插件并一键升级".into(),
            locked_remote: false,
        });
    }

    None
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
        Some(t) if t > 0 => {
            let pct = ((downloaded.saturating_mul(100)) / t).min(100);
            format!(
                "{} / {} ({pct}%)",
                format_bytes(downloaded),
                format_bytes(t)
            )
        }
        _ if downloaded > 0 => format!("已下载 {}", format_bytes(downloaded)),
        _ => "正在准备下载…".into(),
    };
    let track_bg = c(p.surface_container_high);
    let fill_bg = c(p.accent);

    ui.column().w_fill().gap(6.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                label(ui, type_scale::CAPTION, p.text_secondary, "下载进度");
                label(ui, type_scale::CAPTION, p.text_primary, &summary)
                    .font_weight(weight(600))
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
                    let radius = h * 0.5;
                    painter.rounded(Rect::new(0.0, 0.0, w, h), radius, track_bg);
                    match ratio {
                        Some(r) => {
                            let fill_w = (w * r).max(if r > 0.0 { h } else { 0.0 }).min(w);
                            if fill_w > 0.0 {
                                painter.rounded(Rect::new(0.0, 0.0, fill_w, h), radius, fill_bg);
                            }
                        }
                        None => {
                            let seg_w = (w * 0.28).max(24.0).min(w);
                            painter.rounded(Rect::new(0.0, 0.0, seg_w, h), radius, fill_bg);
                        }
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

fn render_compact_notes_preview(ui: &mut Ui<'_>, p: &Palette, raw: Option<&str>) {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let parsed = parse_release_notes(raw);
    if parsed.is_empty() {
        return;
    }
    let mut items: Vec<&str> = Vec::new();
    for section in &parsed.sections {
        for item in &section.items {
            items.push(item.as_str());
            if items.len() >= 4 {
                break;
            }
        }
        if items.len() >= 4 {
            break;
        }
    }
    if items.is_empty() {
        return;
    }
    tonal_card(ui, p).p(12.0).gap(5.0).show(|ui| {
        label(ui, type_scale::CAPTION, p.text_tertiary, "更新亮点");
        for item in items {
            ui.row().w_fill().items_start().gap(6.0).show(|ui| {
                label(ui, type_scale::CAPTION, p.accent_text, "•");
                label(ui, type_scale::SUB, p.text_secondary, item)
                    .w_fill()
                    .line_clamp(2);
            });
        }
    });
}

impl ShellView {
    pub(super) fn refresh_ota_disk_status_now(&mut self) {
        if self.updates_rx.is_none() {
            return;
        }
        if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
            self.ota_disk_status = Some(OtaStatus::load(&dirs.data));
        }
        self.ota_disk_status_at = Some(Instant::now());
    }

    pub(super) fn refresh_ota_disk_status_if_needed(&mut self, ui: &mut Ui<'_>) {
        if self.updates_rx.is_none() {
            return;
        }
        let is_downloading = self
            .live
            .as_ref()
            .and_then(|l| l.ota.as_ref())
            .is_some_and(|o| matches!(o.state, UpdateState::Downloading { .. }));
        let should_seed = self.ota_disk_status.is_none()
            && (self.update_dialog_open || self.page == PageId::Settings(SettingsSection::About));
        if !is_downloading && !should_seed {
            return;
        }
        let stale = self
            .ota_disk_status_at
            .is_none_or(|at| at.elapsed() >= DISK_STATUS_POLL_INTERVAL);
        if stale {
            self.refresh_ota_disk_status_now();
        }
        if is_downloading {
            ui.request_repaint_after(DISK_STATUS_POLL_INTERVAL);
        }
    }

    pub(super) fn ota_workspace_banner(&mut self, ui: &mut Ui<'_>) {
        if self.is_remote_workspace() {
            return;
        }
        let Some(ota) = self.live.as_ref().and_then(|l| l.ota.as_ref()) else {
            return;
        };
        let ota_restarting = self.ota_restarting || crate::updater::is_ota_apply_in_progress();
        let ota_status = Some(&ota.status);
        let (dismiss_key, status, icon, message, primary_label, is_ready) = match &ota.state {
            UpdateState::Ready(prep) if !ota_restarting => (
                format!("ready:{}", prep.version),
                Status::Ok,
                IconName::Sparkle,
                format!("ZenPie v{} 更新已校验就绪，重启后立即生效。", prep.version),
                "立即重启并更新",
                true,
            ),
            UpdateState::Failed(err) if ota_external_manager(ota_status).is_none() => (
                format!("failed:{err}"),
                Status::Warn,
                IconName::Warning,
                format!("软件更新失败：{err}"),
                "查看详情",
                false,
            ),
            _ => return,
        };
        if self.ota_banner_dismissed_key.as_deref() == Some(dismiss_key.as_str()) {
            return;
        }

        let p = *self.palette();
        let mut restart_now = false;
        let mut open_dialog = false;
        let mut dismiss = false;

        ui.row()
            .w_fill()
            .px(size::CONTENT_PAD.1)
            .pt(12.0)
            .show(|ui| {
                banner_card(ui, &p, status, icon, &message, |ui| {
                    if ui.button(primary_label).primary().clicked() {
                        if is_ready {
                            restart_now = true;
                        } else {
                            open_dialog = true;
                        }
                    }
                    if is_ready && ui.button("详情").outline().clicked() {
                        open_dialog = true;
                    }
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .ghost()
                        .icon_only()
                        .tooltip("暂不提醒")
                        .clicked()
                    {
                        dismiss = true;
                    }
                });
            });

        if dismiss {
            self.ota_banner_dismissed_key = Some(dismiss_key);
        }
        if open_dialog {
            self.update_dialog_open = true;
        }
        if restart_now && let Some(live) = &mut self.live {
            self.ota_restarting = true;
            let _ = live.tx.send(Command::OtaRestartAndApply);
            live.message = Some("正在重启并完成更新…".into());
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
        let is_remote = self.is_remote_workspace();
        let ota_snap = self.live.as_ref().and_then(|l| l.ota.clone());
        let ota_state = ota_snap
            .as_ref()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);
        let channel = ota_snap
            .as_ref()
            .map(|o| o.prefs.channel)
            .unwrap_or(UpdateChannel::Stable);
        let ota_restarting = self.ota_restarting || crate::updater::is_ota_apply_in_progress();
        let ota_status = ota_snap
            .as_ref()
            .map(|o| &o.status)
            .or(self.ota_disk_status.as_ref());
        let ext_manager = ota_external_manager(ota_status);
        let prev_version = ota_previous_version(ota_status).map(str::to_string);
        let batch_updating_plugins = self.live.as_ref().is_some_and(|l| l.batch_updating_plugins);

        let updatable_plugins: Vec<(String, String, String, bool)> = self
            .live
            .as_ref()
            .and_then(|l| l.local_plugins.as_ref())
            .map(|lp| {
                lp.installed
                    .iter()
                    .filter_map(|row| {
                        let latest = plugin_row_available_version(row)?;
                        Some((
                            row.name.clone(),
                            row.version.clone(),
                            latest.to_string(),
                            plugin_row_requires_review(row),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let safe_plugin_count = updatable_plugins
            .iter()
            .filter(|(_, _, _, rev)| !rev)
            .count();
        let review_plugin_count = updatable_plugins
            .iter()
            .filter(|(_, _, _, rev)| *rev)
            .count();

        let mut close_now = false;
        let mut check_now = false;
        let mut download_offer: Option<ReleaseOffer> = None;
        let mut restart_apply = false;
        let mut apply_safe_plugins = false;
        let mut goto_plugins = false;
        let mut goto_about = false;
        let mut copy_command: Option<String> = None;

        let subtitle = format!(
            "当前版本 v{} · {}",
            env!("CARGO_PKG_VERSION"),
            match channel {
                UpdateChannel::Stable => "稳定版通道",
                UpdateChannel::Prerelease => "预发布通道",
            }
        );

        let modal =
            modal_window_sized(ui, &p, size::MODAL_COMPACT_W, 520.0, progress, true, |ui| {
                if modal_header_bar(ui, &p, "软件与插件更新", Some(&subtitle)).clicked() {
                    close_now = true;
                }

                scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                ui.row().items_center().gap(7.0).show(|ui| {
                                    ui.icon(IconName::Sparkle)
                                        .size(14.0)
                                        .text_color(c(p.accent_text));
                                    label(ui, type_scale::GROUP, p.text_primary, "桌面客户端");
                                });
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
                                    if let Some(prev) = &prev_version {
                                        subtle_pill(
                                            ui,
                                            &p,
                                            format!("已从 v{} 升级", prev.trim_start_matches('v')),
                                        );
                                    }
                                });
                            });

                        if is_remote {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前处于远程服务器工作区，桌面客户端更新仅限本地实例操作。",
                            )
                            .w_fill();
                        } else if let Some(mgr) = ext_manager {
                            if let Some(cmd) = render_ota_external_manager_card(ui, &p, mgr) {
                                copy_command = Some(cmd);
                            }
                        } else {
                            let offer_notes = |ver: &str| {
                                ota_status
                                    .and_then(|s| s.offer.as_ref())
                                    .filter(|o| o.version == ver)
                                    .and_then(|o| o.release_notes.as_deref())
                            };
                            match &ota_state {
                                UpdateState::Ready(prep) => {
                                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                                        dot(ui, &p, Status::Ok);
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            format!(
                                                "v{} 已下载校验就绪，重启后完成升级",
                                                prep.version
                                            ),
                                        )
                                        .w_fill();
                                    });
                                    let ready_notes = prep
                                        .manifest
                                        .release_notes
                                        .as_deref()
                                        .or_else(|| offer_notes(&prep.version));
                                    render_compact_notes_preview(ui, &p, ready_notes);
                                    ui.row().items_center().gap(8.0).show(|ui| {
                                        if ui
                                            .button(if ota_restarting {
                                                "正在重启更新…"
                                            } else {
                                                "立即重启并更新"
                                            })
                                            .primary()
                                            .disabled(ota_restarting)
                                            .clicked()
                                        {
                                            restart_apply = true;
                                        }
                                        if ui.button("稍后").outline().clicked() {
                                            close_now = true;
                                        }
                                    });
                                }
                                UpdateState::Downloading { version } => {
                                    let (done, total) = ota_download_progress(ota_status, version);
                                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                                        dot(ui, &p, Status::Idle);
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            format!("正在下载 ZenPie v{version}…"),
                                        )
                                        .w_fill();
                                    });
                                    render_ota_progress_bar(ui, &p, done, total);
                                    render_compact_notes_preview(ui, &p, offer_notes(version));
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "后台下载完成后会提示重启，可先关闭此窗口继续工作。",
                                    )
                                    .w_fill();
                                }
                                UpdateState::Available(offer) => {
                                    ui.row().w_fill().flex_wrap().items_center().gap(8.0).show(
                                        |ui| {
                                            dot(ui, &p, Status::Ok);
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_primary,
                                                format!("发现新版本 v{}", offer.version),
                                            );
                                            if offer.is_prerelease {
                                                info_pill(ui, &p, "预发布");
                                            }
                                        },
                                    );
                                    render_compact_notes_preview(
                                        ui,
                                        &p,
                                        offer.release_notes.as_deref(),
                                    );
                                    ui.row().items_center().gap(8.0).show(|ui| {
                                        if ui.button("下载更新").primary().clicked() {
                                            download_offer = Some(offer.clone());
                                        }
                                        if ui.button("稍后").outline().clicked() {
                                            close_now = true;
                                        }
                                    });
                                }
                                UpdateState::Checking => {
                                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                                        dot(ui, &p, Status::Idle);
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "正在连接更新源检查新版本…",
                                        );
                                    });
                                }
                                UpdateState::Failed(err) => {
                                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                                        dot(ui, &p, Status::Error);
                                        label(ui, type_scale::SUB, p.error, err).w_fill();
                                    });
                                    if ui
                                        .button("重试检查")
                                        .icon(IconName::Refresh)
                                        .primary()
                                        .clicked()
                                    {
                                        check_now = true;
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
                                                dot(ui, &p, Status::Ok);
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    "当前已是最新版本",
                                                );
                                            });
                                            if ui
                                                .button("检查更新")
                                                .icon(IconName::Refresh)
                                                .outline()
                                                .clicked()
                                            {
                                                check_now = true;
                                            }
                                        });
                                }
                            }
                        }
                    });

                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "扩展插件更新");
                                if updatable_plugins.is_empty() {
                                    status_pill(ui, &p, Status::Ok, "全部最新");
                                } else {
                                    info_pill(
                                        ui,
                                        &p,
                                        format!("{} 项可更新", updatable_plugins.len()),
                                    );
                                }
                            });

                        if updatable_plugins.is_empty() {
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
                                    if ui.button("管理插件").ghost().clicked() {
                                        goto_plugins = true;
                                    }
                                });
                        } else {
                            ui.column().w_fill().gap(8.0).show(|ui| {
                                for (idx, (name, cur, latest, review)) in
                                    updatable_plugins.iter().take(4).enumerate()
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
                                if updatable_plugins.len() > 4 {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!(
                                            "另有 {} 项插件可更新…",
                                            updatable_plugins.len() - 4
                                        ),
                                    );
                                }
                            });

                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                if safe_plugin_count > 0
                                    && ui
                                        .button(if batch_updating_plugins {
                                            "正在更新安全插件…".into()
                                        } else {
                                            format!("一键更新安全插件 ({safe_plugin_count})")
                                        })
                                        .primary()
                                        .disabled(batch_updating_plugins)
                                        .clicked()
                                {
                                    apply_safe_plugins = true;
                                }
                                if (review_plugin_count > 0 || safe_plugin_count == 0)
                                    && ui.button("前往插件页确认").outline().clicked()
                                {
                                    goto_plugins = true;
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
                            if ui.button("更新设置与版本历史").ghost().clicked() {
                                goto_about = true;
                            }
                            if ui.button("关闭").outline().clicked() {
                                close_now = true;
                            }
                        });
                });
            });

        if modal.should_close() || close_now {
            self.update_dialog_open = false;
        }
        if let Some(cmd) = copy_command {
            ui.copy_text(&cmd);
            self.push_toast("已复制更新命令到剪贴板", false);
        }
        if check_now && let Some(live) = &mut self.live {
            let _ = live.tx.send(Command::OtaCheck);
            live.message = Some(OTA_CHECKING_MESSAGE.into());
        }
        if let Some(offer) = download_offer
            && let Some(live) = &mut self.live
        {
            let _ = live.tx.send(Command::OtaDownload(offer));
            live.message = Some(OTA_DOWNLOADING_MESSAGE.into());
        }
        if restart_apply && let Some(live) = &mut self.live {
            self.ota_restarting = true;
            let _ = live.tx.send(Command::OtaRestartAndApply);
            live.message = Some("正在重启并完成更新…".into());
        }
        if apply_safe_plugins && let Some(live) = &mut self.live {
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
