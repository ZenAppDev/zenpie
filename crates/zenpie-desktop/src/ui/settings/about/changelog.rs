use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, hairline_h, label, mono_chip, pointer_on_hover, surface_card,
};
use cpui::Ui;
use cpui_icons::IconName;

use super::super::about_notes::{
    NotesSection, NotesSectionKind, current_version_changelog, parse_release_notes,
};
use super::{AboutUiState, ZENPIE_RELEASES_URL, about_card_header, open_external_url};

const DEFAULT_CURRENT_PREVIEW_ITEMS: usize = 8;

fn section_badge_colors(p: &Palette, kind: NotesSectionKind) -> (u32, u32, bool) {
    match kind {
        NotesSectionKind::Added => (p.ok, p.ok_soft, false),
        NotesSectionKind::Changed => (p.info, p.info_soft, false),
        NotesSectionKind::Fixed => (p.warn, p.warn_soft, false),
        NotesSectionKind::Other => (p.text_secondary, p.surface_container, true),
    }
}

pub(super) fn render_notes_sections(
    ui: &mut Ui<'_>,
    p: &Palette,
    sections: &[NotesSection],
    max_items: Option<usize>,
) {
    let mut rendered = 0usize;
    let limit = max_items.unwrap_or(usize::MAX);

    ui.column().w_fill().gap(12.0).show(|ui| {
        for sec in sections {
            if rendered >= limit {
                break;
            }
            let remaining = limit - rendered;
            let slice_len = sec.items.len().min(remaining);
            if slice_len == 0 {
                continue;
            }
            ui.column().w_fill().gap(7.0).show(|ui| {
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

pub(super) fn render_expand_toggle(
    ui: &mut Ui<'_>,
    expanded: &mut bool,
    total: usize,
    collapsed_limit: usize,
) {
    if total <= collapsed_limit {
        return;
    }
    let text = if *expanded {
        "收起条目".to_string()
    } else {
        format!("展开全部（共 {total} 项）")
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

impl ShellView {
    pub(super) fn about_changelog_card(&mut self, ui: &mut Ui<'_>, about_state: &mut AboutUiState) {
        let p = self.palette;
        let resolved = current_version_changelog();
        let installed_override = resolved
            .fallback_notice
            .is_some()
            .then(|| {
                let st = self
                    .live
                    .as_ref()
                    .and_then(|l| l.ota.as_ref())
                    .map(|o| &o.status)
                    .or(self.ota_disk_status.as_ref())?;
                let n = st
                    .installed_release_notes
                    .as_ref()
                    .filter(|n| n.version.trim_start_matches('v') == env!("CARGO_PKG_VERSION"))?;
                let parsed = parse_release_notes(&n.release_notes);
                (!parsed.is_empty()).then_some(parsed)
            })
            .flatten();
        let (matched_ver, matched_date, display_notes, notice_text) =
            match installed_override.as_ref() {
                Some(parsed) => (
                    env!("CARGO_PKG_VERSION"),
                    None,
                    parsed,
                    Some("当前运行预发布版本，以下为本次发布来自 GitHub Releases 的更新说明。"),
                ),
                None => (
                    resolved.matched_version.as_str(),
                    resolved.date.as_deref(),
                    &resolved.notes,
                    resolved.fallback_notice.as_deref(),
                ),
            };
        let mut open_releases = false;
        let mut history_toggle: Option<String> = None;

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            about_card_header(ui, &p, IconName::History, "更新日志", |ui| {
                mono_chip(ui, &p, format!("v{matched_ver}"));
                if let Some(date) = matched_date {
                    label(ui, type_scale::CAPTION, p.text_tertiary, date);
                }
            });

            if let Some(notice) = notice_text {
                label(ui, type_scale::CAPTION, p.text_secondary, notice).w_fill();
            }

            if display_notes.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前版本暂未收录本地变更记录，可前往 GitHub Releases 查看完整发布说明。",
                )
                .w_fill();
            } else {
                let limit =
                    (!about_state.current_notes_expanded).then_some(DEFAULT_CURRENT_PREVIEW_ITEMS);
                render_notes_sections(ui, &p, &display_notes.sections, limit);
            }

            let total_cur = display_notes.total_items();
            let has_history = !resolved.history.is_empty();
            hairline_h(ui, &p);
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
                        if has_history {
                            let hist_label = if about_state.history_expanded {
                                "收起历史版本".to_string()
                            } else {
                                format!("历史版本（{} 个）", resolved.history.len())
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
                        .button("GitHub Releases")
                        .icon(IconName::ExternalLink)
                        .ghost()
                        .clicked()
                    {
                        open_releases = true;
                    }
                });

            if about_state.history_expanded && has_history {
                hairline_h(ui, &p);
                let tile_bg = c(p.surface_container_low);
                let hover_bg = c(p.hover);
                ui.column().w_fill().gap(8.0).show(|ui| {
                    for entry in &resolved.history {
                        let expanded = about_state
                            .expanded_history_versions
                            .contains(&entry.version);
                        let count = entry.notes.total_items();
                        ui.column()
                            .w_fill()
                            .rounded(size::TRACK_RADIUS)
                            .bg(tile_bg)
                            .border(1.0, c(p.hairline))
                            .gap(0.0)
                            .show(|ui| {
                                let (_, resp) = ui
                                    .row()
                                    .w_fill()
                                    .px(12.0)
                                    .py(9.0)
                                    .rounded(size::TRACK_RADIUS)
                                    .hover(|s| s.bg(hover_bg))
                                    .items_center()
                                    .justify_between()
                                    .show_with_response(|ui| {
                                        ui.row().items_center().gap(8.0).show(|ui| {
                                            ui.icon(if expanded {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            })
                                            .size(14.0)
                                            .text_color(c(p.text_tertiary));
                                            mono_chip(ui, &p, format!("v{}", entry.version));
                                            if let Some(d) = &entry.date {
                                                label(ui, type_scale::CAPTION, p.text_tertiary, d);
                                            }
                                        });
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            format!("{count} 项变更"),
                                        )
                                        .truncate();
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    history_toggle = Some(entry.version.clone());
                                }
                                if expanded {
                                    ui.column().w_fill().px(14.0).pb(12.0).gap(8.0).show(|ui| {
                                        hairline_h(ui, &p);
                                        ui.column().w_fill().pt(6.0).show(|ui| {
                                            if entry.notes.is_empty() {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    "该版本未附带详细条目说明。",
                                                )
                                                .w_fill();
                                            } else {
                                                render_notes_sections(
                                                    ui,
                                                    &p,
                                                    &entry.notes.sections,
                                                    None,
                                                );
                                            }
                                        });
                                    });
                                }
                            });
                    }
                });
            }
        });

        if let Some(ver) = history_toggle
            && !about_state.expanded_history_versions.remove(&ver)
        {
            about_state.expanded_history_versions.insert(ver);
        }
        if open_releases {
            open_external_url(ZENPIE_RELEASES_URL);
        }
    }
}
