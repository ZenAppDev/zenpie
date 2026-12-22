use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_x::ota::{ReleaseOffer, UpdateChannel, UpdateState};

use super::about_notes::{
    NotesSection, NotesSectionKind, ParsedReleaseNotes, current_version_changelog,
    parse_release_notes,
};
use super::{ZENPIE_HOMEPAGE_URL, open_external_url};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, info_pill, label, mono_chip, padded_page, page_header_bar,
    pointer_on_hover, scroll_column, section_heading, state_layer_hover, status_pill, subtle_pill,
    surface_card, tonal_card, weight,
};
use crate::ui::update_dialog::{
    ota_download_progress, ota_external_manager, ota_previous_version,
    render_ota_external_manager_card, render_ota_progress_bar,
};

pub(super) const ZENPIE_REPO_URL: &str = "https://github.com/ZenAppDev/zenpie";

pub(super) const ZENPIE_RELEASES_URL: &str = "https://github.com/ZenAppDev/zenpie/releases";

pub(super) const ZENPIE_ISSUES_URL: &str = "https://github.com/ZenAppDev/zenpie/issues";

pub(super) const ZENPIE_PLUGINS_REPO_URL: &str = "https://github.com/ZenAppDev/zenpie-plugins";

pub(super) const ZENPIE_DOCS_URL: &str =
    "https://github.com/ZenAppDev/zenpie/blob/main/docs/INDEX.md";

pub(super) const ZENPIE_CONTRIBUTORS_URL: &str =
    "https://github.com/ZenAppDev/zenpie/graphs/contributors";

pub(super) const CONTRIBUTORS: &[(&str, &str)] = &[
    ("Jorben", "https://github.com/Jorben"),
    ("MCapricorns", "https://github.com/MCapricorns"),
    ("ZephyrDeng", "https://github.com/ZephyrDeng"),
    ("Conansgithub", "https://github.com/Conansgithub"),
    ("linhai0872", "https://github.com/linhai0872"),
    ("YangChengxxyy", "https://github.com/YangChengxxyy"),
    ("materialinhai", "https://github.com/materialinhai"),
];

const DEFAULT_INCOMING_PREVIEW_ITEMS: usize = 6;
const DEFAULT_CURRENT_PREVIEW_ITEMS: usize = 8;

struct IncomingReleaseView {
    version: String,
    is_prerelease: bool,
    is_ready: bool,
    raw_notes: Option<String>,
    notes_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct AboutUiState {
    incoming_notes_expanded: bool,
    current_notes_expanded: bool,
    history_expanded: bool,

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

fn ota_switch_tile(
    ui: &mut Ui<'_>,
    p: &Palette,
    tile_bg: cpui::Color,
    title: &str,
    subtitle: &str,
    value: &mut bool,
) -> bool {
    let mut changed = false;
    ui.row()
        .w_fill()
        .min_w(0.0)
        .px(14.0)
        .py(11.0)
        .rounded(size::CARD_RADIUS)
        .bg(tile_bg)
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| {
            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                label(ui, type_scale::SUB, p.text_primary, title)
                    .font_weight(weight(500))
                    .w_fill();
                label(ui, type_scale::CAPTION, p.text_secondary, subtitle).w_fill();
            });
            if ui.switch(value, "").changed() {
                changed = true;
            }
        });
    changed
}

fn section_badge_colors(p: &Palette, kind: NotesSectionKind) -> (u32, u32, bool) {
    match kind {
        NotesSectionKind::Added => (p.ok, p.ok_soft, false),
        NotesSectionKind::Changed => (p.info, p.info_soft, false),
        NotesSectionKind::Fixed => (p.warn, p.warn_soft, false),
        NotesSectionKind::Other => (p.text_secondary, p.surface_container, true),
    }
}

fn render_notes_sections(
    ui: &mut Ui<'_>,
    p: &Palette,
    sections: &[NotesSection],
    max_items: Option<usize>,
) {
    let mut rendered = 0usize;
    let limit = max_items.unwrap_or(usize::MAX);

    ui.column().w_fill().gap(10.0).show(|ui| {
        for sec in sections {
            if rendered >= limit {
                break;
            }
            let remaining = limit - rendered;
            let slice_len = sec.items.len().min(remaining);
            if slice_len == 0 {
                continue;
            }
            ui.column().w_fill().gap(6.0).show(|ui| {
                if !sec.title.is_empty() {
                    let (fg, bg, bordered) = section_badge_colors(p, sec.kind);
                    ui.row().items_center().gap(6.0).show(|ui| {
                        ui.row()
                            .px(7.0)
                            .py(2.0)
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(bg))
                            .when(bordered, |r| {
                                r.border(1.0, c_alpha(p.outline_variant(), 0.7))
                            })
                            .items_center()
                            .show(|ui| {
                                ui.text(&sec.title)
                                    .text_size(11.5)
                                    .font_semibold()
                                    .line_height(15.0)
                                    .text_color(c(fg));
                            });
                    });
                }
                for item in &sec.items[..slice_len] {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_start()
                        .gap(8.0)
                        .show(|ui| {
                            ui.row()
                                .mt(7.0)
                                .size(5.0, 5.0)
                                .rounded_full()
                                .bg(c(p.text_tertiary));
                            ui.column().w_fill().min_w(0.0).show(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, item)
                                    .w_fill()
                                    .selectable();
                            });
                        });
                }
            });
            rendered += slice_len;
        }
    });
}

fn render_expand_toggle(
    ui: &mut Ui<'_>,
    expanded: &mut bool,
    total: usize,
    collapsed_limit: usize,
) {
    if total <= collapsed_limit {
        return;
    }
    let text = if *expanded {
        "收起部分条目".to_string()
    } else {
        format!("展开全部变更（共 {total} 项）")
    };
    let icon = if *expanded {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    };
    if ui.button(text).icon(icon).ghost().clicked() {
        *expanded = !*expanded;
    }
}

fn release_tag_url(version: &str) -> String {
    let clean = version.trim().trim_start_matches('v');
    format!("{ZENPIE_REPO_URL}/releases/tag/v{clean}")
}

impl ShellView {
    pub(super) fn live_about_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let mut about_state = ui.local("settings-about-ui-state", AboutUiState::default);

        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar(
                ui,
                &p,
                "关于",
                Some("查看当前版本信息、检查软件更新与新版本变更说明、浏览开源仓库与贡献者"),
                |_| {},
            );
            scroll_column(ui).gap(16.0).show(|ui| {
                self.about_identity_card(ui);
                self.about_ota_card(ui, &mut about_state);
                self.about_current_changelog_card(ui, &mut about_state);
                self.about_project_and_contributors_card(ui);
            });
        });

        ui.local_mut("settings-about-ui-state", AboutUiState::default, |slot| {
            *slot = about_state;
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
        let platform_tag = format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH);
        let brand_bmp = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };

        let mut copy_version = false;

        surface_card(ui, &p).p(18.0).gap(10.0).show(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(14.0)
                .show(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(240.0)
                        .items_center()
                        .gap(14.0)
                        .show(|ui| {
                            ui.row()
                                .size(44.0, 44.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.surface_container_high))
                                .center()
                                .show(|ui| {
                                    if let Some(bmp) = &brand_bmp {
                                        ui.image(bmp).size(28.0, 28.0);
                                    } else {
                                        ui.icon(IconName::Sparkle)
                                            .size(22.0)
                                            .text_color(c(p.accent_text));
                                    }
                                });

                            ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                                ui.row().flex_wrap().items_center().gap(7.0).show(|ui| {
                                    label(ui, type_scale::H1, p.text_primary, "ZenPie");
                                    mono_chip(ui, &p, format!("v{app_ver}"));
                                    if is_prerelease {
                                        info_pill(ui, &p, "预发布测试版");
                                    }
                                    subtle_pill(ui, &p, "MIT 开源");
                                    if let Some(ref dv) = daemon_ver {
                                        subtle_pill(ui, &p, format!("服务 v{dv}"));
                                    }
                                    if let Some(prev) = ota_previous_version(
                                        self.live
                                            .as_ref()
                                            .and_then(|l| l.ota.as_ref())
                                            .map(|o| &o.status)
                                            .or(self.ota_disk_status.as_ref()),
                                    ) {
                                        subtle_pill(
                                            ui,
                                            &p,
                                            format!("已从 v{} 升级", prev.trim_start_matches('v')),
                                        );
                                    }
                                    subtle_pill(ui, &p, &platform_tag);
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
        });

        if copy_version {
            let summary = match &daemon_ver {
                Some(dv) => format!("ZenPie v{app_ver} ({platform_tag}) · daemon v{dv}"),
                None => format!("ZenPie v{app_ver} ({platform_tag})"),
            };
            ui.copy_text(&summary);
            self.push_toast("已复制版本信息", false);
        }
    }

    fn about_ota_card(&mut self, ui: &mut Ui<'_>, about_state: &mut AboutUiState) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            surface_card(ui, &p).p(20.0).gap(10.0).show(|ui| {
                section_heading(ui, &p, IconName::Refresh, "软件更新", |ui| {
                    mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
                });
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

        let (st, state_text, status_badge) = match &ota_state {
            UpdateState::Idle => (
                Status::Idle,
                format!(
                    "当前版本 v{}，可点击下方按钮检查官方新版本",
                    env!("CARGO_PKG_VERSION")
                ),
                None,
            ),
            UpdateState::Checking => (
                Status::Warn,
                if prefs.channel.allows_prereleases() {
                    "正在检查官方最新正式版与预发布版本…".to_string()
                } else {
                    "正在检查官方最新稳定版本…".to_string()
                },
                Some((Status::Warn, "检查中")),
            ),
            UpdateState::UpToDate => (
                Status::Ok,
                format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
                Some((Status::Ok, "已是最新")),
            ),
            UpdateState::Available(offer) => (
                Status::Ok,
                format!(
                    "发现新版本 v{}，查看下方更新内容后即可下载升级",
                    offer.version
                ),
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
                format!("正在下载并校验 v{version} 更新包…"),
                Some((Status::Warn, "下载中")),
            ),
            UpdateState::Ready(prep) => (
                Status::Ok,
                if prefs.auto_check && prefs.auto_apply_when_idle && !auto_disabled {
                    format!(
                        "v{} 已下载并校验完成，将在网关空闲后自动重启更新（也可立即手动重启）",
                        prep.version
                    )
                } else {
                    format!("v{} 已下载并校验完成，重启即可生效", prep.version)
                },
                Some((Status::Ok, "待重启生效")),
            ),
            UpdateState::Failed(err) => (
                Status::Error,
                format!("检查或下载更新失败：{err}"),
                Some((Status::Error, "检查失败")),
            ),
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
                Some(IncomingReleaseView {
                    version: version.clone(),
                    is_prerelease: version.contains('-'),
                    is_ready: false,
                    raw_notes: cached.and_then(|(_, n, _)| n.clone()),
                    notes_url: cached.and_then(|(_, _, u)| u.clone()),
                })
            }
            UpdateState::Ready(prep) => {
                let cached = about_state
                    .cached_update_notes
                    .as_ref()
                    .filter(|(v, _, _)| v == &prep.version);
                Some(IncomingReleaseView {
                    version: prep.version.clone(),
                    is_prerelease: prep.version.contains('-'),
                    is_ready: true,
                    raw_notes: prep
                        .manifest
                        .release_notes
                        .clone()
                        .or_else(|| cached.and_then(|(_, n, _)| n.clone())),
                    notes_url: prep
                        .manifest
                        .notes_url
                        .clone()
                        .or_else(|| cached.and_then(|(_, _, u)| u.clone())),
                })
            }
            _ => None,
        };

        let mut prefs_changed = false;
        let mut check_now = false;
        let mut download_offer: Option<ReleaseOffer> = None;
        let mut restart_apply = false;
        let mut open_url: Option<String> = None;
        let mut copy_mgr_cmd: Option<String> = None;
        let ota_status = live
            .ota
            .as_ref()
            .map(|o| &o.status)
            .or(self.ota_disk_status.as_ref());
        let ext_manager = ota_external_manager(ota_status);

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::Refresh, "软件更新", |ui| {
                if let Some((badge_st, badge_label)) = status_badge {
                    status_pill(ui, &p, badge_st, badge_label);
                } else {
                    mono_chip(ui, &p, format!("v{}", env!("CARGO_PKG_VERSION")));
                }
            });

            ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                dot(ui, &p, st);
                label(ui, type_scale::SUB, p.text_secondary, &state_text).w_fill();
            });

            if let UpdateState::Downloading { version } = &ota_state {
                let (done, total) = ota_download_progress(ota_status, version);
                render_ota_progress_bar(ui, &p, done, total);
            }

            if let Some(mgr) = ext_manager {
                copy_mgr_cmd = render_ota_external_manager_card(ui, &p, mgr);
            }

            if auto_disabled {
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    "当前处于开发版本或已手动禁用自动检查，仅支持手动点击检查更新。",
                )
                .w_fill();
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
                tonal_card(ui, &p).p(14.0).gap(10.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .show(|ui| {
                                ui.row().flex_wrap().items_center().gap(7.0).show(|ui| {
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

                        hairline_h(ui, &p);

                        if parsed.is_empty() {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "该发布版本未附带正文更新说明，可点击右侧「在 GitHub 查看」浏览完整提交记录。",
                            )
                            .w_fill();
                        } else {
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


            ui.row()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| {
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
                            let restarting = self.ota_restarting
                                || crate::updater::is_ota_apply_in_progress();
                            if ui
                                .button(if restarting {
                                    "正在重启更新…"
                                } else {
                                    "立即重启更新"
                                })
                                .primary()
                                .disabled(restarting)
                                .clicked()
                            {
                                restart_apply = true;
                            }
                        }
                        _ => {}
                    }
                });

            hairline_h(ui, &p);
            let pref_tile_bg = if p.is_translucent() {
                c_alpha(p.surface_container_high, 0.72)
            } else {
                c(p.surface_container_high)
            };
            let pref_cols = if ui.window_size().0 < 920.0 { 1 } else { 2 };
            ui.grid_cols(pref_cols)
                .w_fill()
                .gap(10.0)
                .items_stretch()
                .show(|ui| {
                    if ota_switch_tile(
                        ui,
                        &p,
                        pref_tile_bg,
                        "启动与每日自动检查更新",
                        "发现新版本时在顶部栏给出轻提示，不打断工作",
                        &mut prefs.auto_check,
                    ) {
                        prefs_changed = true;
                    }
                    if ota_switch_tile(
                        ui,
                        &p,
                        pref_tile_bg,
                        "网关空闲时自动重启更新",
                        "发现新版本后自动下载，并在网关连续空闲 60 秒且无未保存编辑时静默重启生效",
                        &mut prefs.auto_apply_when_idle,
                    ) {
                        prefs_changed = true;
                    }
                    if ota_switch_tile(
                        ui,
                        &p,
                        pref_tile_bg,
                        "发现新版本时自动在后台下载",
                        "即使关闭空闲自动重启，也在后台预先下载并校验更新包",
                        &mut prefs.auto_download,
                    ) {
                        prefs_changed = true;
                    }
                    let mut receive_prereleases = prefs.channel.allows_prereleases();
                    if ota_switch_tile(
                        ui,
                        &p,
                        pref_tile_bg,
                        "接收预发布测试版",
                        "提前体验候选测试版（-rc）；关闭后下个正式版切回稳定版",
                        &mut receive_prereleases,
                    ) {
                        prefs.channel = if receive_prereleases {
                            UpdateChannel::Prerelease
                        } else {
                            UpdateChannel::Stable
                        };
                        prefs_changed = true;
                    }
                    if ota_switch_tile(
                        ui,
                        &p,
                        pref_tile_bg,
                        "自动更新常规插件",
                        "每 15 分钟自动检查插件更新，自动升级未锁定且无新增权限的插件，新增权限仍需手动确认",
                        &mut prefs.auto_update_plugins,
                    ) {
                        prefs_changed = true;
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

    fn about_current_changelog_card(&mut self, ui: &mut Ui<'_>, about_state: &mut AboutUiState) {
        let p = self.palette;
        let resolved = current_version_changelog();
        let mut open_releases = false;

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::History, "当前版本更新内容", |ui| {
                mono_chip(ui, &p, format!("v{}", resolved.matched_version));
                if let Some(date) = &resolved.date {
                    subtle_pill(ui, &p, date);
                }
            });

            if let Some(notice) = &resolved.fallback_notice {
                label(ui, type_scale::SUB, p.text_secondary, notice).w_fill();
            }

            hairline_h(ui, &p);

            if resolved.notes.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前版本暂未收录本地变更记录，可前往 GitHub Releases 查看完整发布说明。",
                )
                .w_fill();
            } else {
                let limit = if about_state.current_notes_expanded {
                    None
                } else {
                    Some(DEFAULT_CURRENT_PREVIEW_ITEMS)
                };
                render_notes_sections(ui, &p, &resolved.notes.sections, limit);
            }

            let total_cur = resolved.notes.total_items();
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                        render_expand_toggle(
                            ui,
                            &mut about_state.current_notes_expanded,
                            total_cur,
                            DEFAULT_CURRENT_PREVIEW_ITEMS,
                        );
                        if !resolved.history.is_empty() {
                            let hist_label = if about_state.history_expanded {
                                "收起历史版本记录".to_string()
                            } else {
                                format!("查看更早版本记录（{} 个版本）", resolved.history.len())
                            };
                            let hist_icon = if about_state.history_expanded {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            };
                            if ui.button(hist_label).icon(hist_icon).ghost().clicked() {
                                about_state.history_expanded = !about_state.history_expanded;
                            }
                        }
                    });

                    if ui
                        .button("全部发布记录")
                        .icon(IconName::ExternalLink)
                        .ghost()
                        .clicked()
                    {
                        open_releases = true;
                    }
                });

            if about_state.history_expanded && !resolved.history.is_empty() {
                for entry in resolved.history.iter().take(5) {
                    hairline_h(ui, &p);
                    ui.column().w_fill().gap(8.0).show(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            mono_chip(ui, &p, format!("v{}", entry.version));
                            if let Some(d) = &entry.date {
                                label(ui, type_scale::CAPTION, p.text_tertiary, d);
                            }
                        });
                        render_notes_sections(ui, &p, &entry.notes.sections, Some(6));
                    });
                }
            }
        });

        if open_releases {
            open_external_url(ZENPIE_RELEASES_URL);
        }
    }

    fn about_project_and_contributors_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let tile_bg = if p.is_translucent() {
            c_alpha(p.surface_container_high, 0.78)
        } else {
            c(p.surface_container_high)
        };
        let mut open_url: Option<&'static str> = None;

        let links: &[(IconName, &str, &str, &str)] = &[
            (
                IconName::GitBranch,
                "GitHub 项目仓库",
                "github.com/ZenAppDev/zenpie",
                ZENPIE_REPO_URL,
            ),
            (
                IconName::Globe,
                "官方网站",
                "zenappdev.com",
                ZENPIE_HOMEPAGE_URL,
            ),
            (
                IconName::History,
                "版本发布（Releases）",
                "下载全平台安装包与完整变更日志",
                ZENPIE_RELEASES_URL,
            ),
            (
                IconName::Warning,
                "问题反馈（Issues）",
                "报告问题或提出新功能建议",
                ZENPIE_ISSUES_URL,
            ),
            (
                IconName::Modules,
                "官方插件仓库",
                "github.com/ZenAppDev/zenpie-plugins",
                ZENPIE_PLUGINS_REPO_URL,
            ),
            (
                IconName::FileText,
                "使用文档与架构",
                "查看快速开始、架构说明与插件开发指南",
                ZENPIE_DOCS_URL,
            ),
        ];

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::Globe, "项目地址与贡献者", |_| {});

            let link_cols = if ui.window_size().0 < 840.0 { 1 } else { 2 };
            ui.grid_cols(link_cols)
                .w_fill()
                .gap(10.0)
                .items_stretch()
                .show(|ui| {
                    for &(icon, title, subtitle, url) in links {
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .min_w(0.0)
                            .px(14.0)
                            .py(11.0)
                            .gap(10.0)
                            .rounded(size::CARD_RADIUS)
                            .bg(tile_bg)
                            .hover(|s| s.bg(hover_bg))
                            .items_center()
                            .justify_between()
                            .show_with_response(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(0.0)
                                    .items_center()
                                    .gap(10.0)
                                    .show(|ui| {
                                        ui.icon(icon).size(15.0).text_color(c(p.text_secondary));
                                        ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                            label(ui, type_scale::BODY, p.text_primary, title)
                                                .font_weight(weight(500))
                                                .truncate();
                                            label(ui, type_scale::CAPTION, p.text_secondary, subtitle)
                                                .truncate();
                                        });
                                    });
                                ui.icon(IconName::ExternalLink)
                                    .size(13.0)
                                    .text_color(c(p.text_tertiary));
                            });
                        pointer_on_hover(ui, &resp);
                        ui.tooltip(&resp, url);
                        if resp.clicked() {
                            open_url = Some(url);
                        }
                    }
                });

            hairline_h(ui, &p);

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.row().items_center().gap(8.0).show(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "贡献者")
                            .font_weight(weight(600));
                        subtle_pill(ui, &p, format!("{} 位贡献者", CONTRIBUTORS.len()));
                    });
                    if ui
                        .button("在 GitHub 查看全部")
                        .icon(IconName::ExternalLink)
                        .ghost()
                        .clicked()
                    {
                        open_url = Some(ZENPIE_CONTRIBUTORS_URL);
                    }
                });

            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "感谢每一位参与 ZenPie 设计、代码、文档与测试的开源贡献者（点击可打开 GitHub 主页）。",
            )
            .w_fill();

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| {
                    for &(handle, profile_url) in CONTRIBUTORS {
                        let initial = handle
                            .chars()
                            .next()
                            .map(|ch| ch.to_ascii_uppercase().to_string())
                            .unwrap_or_else(|| "Z".into());
                        let (_, resp) = ui
                            .row()
                            .px(10.0)
                            .py(6.0)
                            .gap(7.0)
                            .rounded(size::TRACK_RADIUS)
                            .bg(tile_bg)
                            .hover(|s| s.bg(hover_bg))
                            .items_center()
                            .show_with_response(|ui| {
                                ui.row()
                                    .size(20.0, 20.0)
                                    .rounded_full()
                                    .bg(c(p.primary_container))
                                    .center()
                                    .show(|ui| {
                                        ui.text(&initial)
                                            .text_size(11.0)
                                            .font_semibold()
                                            .line_height(14.0)
                                            .text_color(c(p.on_primary_container));
                                    });
                                label(ui, type_scale::SUB, p.text_primary, format!("@{handle}"))
                                    .font_weight(weight(500));
                            });
                        pointer_on_hover(ui, &resp);
                        ui.tooltip(&resp, profile_url);
                        if resp.clicked() {
                            open_url = Some(profile_url);
                        }
                    }
                });
        });

        if let Some(url) = open_url {
            open_external_url(url);
        }
    }
}
