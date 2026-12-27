use super::sheets::{SyncConflictModalState, SyncDrawerCtx, sheet_footer};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, ModalSize, c, c_alpha, hairline_h, label, modal_header_bar, modal_window,
    mono_text, scroll_column,
};
use crate::ui::motion::modal_progress;
use crate::ui::settings::truncate_preview;
use cpui::Ui;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, size, type_scale};
use zenpie_api::{SyncConflictItem, SyncResolutionChoice};

fn conflict_meta(item: &SyncConflictItem, suffix: &str) -> String {
    fn sh(h: Option<&str>) -> &str {
        h.map_or("—", |s| &s[..s.floor_char_boundary(8)])
    }
    format!(
        "本机版本 {} · 远程版本 {}{suffix}",
        sh(item.local_hash.as_deref()),
        sh(item.remote_hash.as_deref())
    )
}

fn resolve_btns(ui: &mut Ui<'_>, primary_remote: bool) -> Option<SyncResolutionChoice> {
    let keep = ui.button("保留本机版本").outline().clicked();
    let remote = ui.button("使用远程版本");
    let accept = if primary_remote {
        remote.primary().clicked()
    } else {
        remote.outline().clicked()
    };
    if keep {
        Some(SyncResolutionChoice::KeepLocal)
    } else if accept {
        Some(SyncResolutionChoice::AcceptRemote)
    } else {
        None
    }
}

#[inline(never)]
fn diff_pane(
    ui: &mut Ui<'_>,
    p: &Palette,
    content: (&str, &str, &str),
    style: (f32, f32, f32, bool),
) {
    let (title, text, empty_msg) = content;
    let (pad, gap, radius, selectable) = style;
    ui.column()
        .w_fill()
        .min_w(0.0)
        .p(pad)
        .gap(gap)
        .rounded(radius)
        .bg(c(p.surface_container_high))
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, title);
            let el = mono_text(
                ui,
                p.text_primary,
                if text.trim().is_empty() {
                    empty_msg
                } else {
                    text
                },
            )
            .w_fill();
            if selectable {
                el.selectable();
            }
        });
}

#[inline(never)]
fn conflict_diff_pair(
    ui: &mut Ui<'_>,
    p: &Palette,
    texts: (&str, &str),
    style: (f32, f32, f32, bool),
) {
    let (local, remote) = texts;
    ui.row().w_fill().gap(style.0.min(10.0)).show(|ui| {
        diff_pane(
            ui,
            p,
            ("本机版本内容", local, "（本机版本已删除或为空）"),
            style,
        );
        diff_pane(
            ui,
            p,
            ("远程版本内容", remote, "（远程版本已删除或为空）"),
            style,
        );
    });
}

pub fn render_sync_conflict_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConflictModalState,
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = modal_progress(
        ui,
        "settings-sync-conflict-drawer",
        state.item.is_some(),
        ctx.reduce_motion,
    );
    let Some(item) = state.item.clone() else {
        return;
    };
    if progress <= 0.0 {
        return;
    }

    let mut choice: Option<SyncResolutionChoice> = None;
    let mut close_now = false;
    let modal = modal_window(ui, p, ModalSize::Detail, progress, ctx.allow_escape, |ui| {
        close_now |= modal_header_bar(ui, p, "配置冲突完整对比", None).clicked();
        ui.column()
            .w_fill()
            .px(20.0)
            .pt(14.0)
            .pb(10.0)
            .gap(4.0)
            .show(|ui| {
                mono_text(ui, p.text_primary, &item.path);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    conflict_meta(&item, "（已暂停自动写入，请选择保留哪一版）"),
                )
                .w_fill();
            });
        hairline_h(ui, p);
        scroll_column(ui).px(20.0).py(14.0).show(|ui| {
            conflict_diff_pair(
                ui,
                p,
                (&item.local_preview, &item.remote_preview),
                (10.0, 6.0, size::CARD_RADIUS, true),
            );
        });
        let mut right_close = false;
        let mut right_choice = None;
        sheet_footer(
            ui,
            p,
            &mut |ui| {
                if ui.button("暂不处理").ghost().clicked() {
                    close_now = true;
                }
            },
            &mut |ui| {
                if let Some(c) = resolve_btns(ui, true) {
                    right_choice = Some(c);
                    right_close = true;
                }
            },
        );
        if right_close {
            close_now = true;
        }
        if right_choice.is_some() {
            choice = right_choice;
        }
    });

    if modal.should_close() {
        close_now = true;
    }
    if let (Some(choice), Some(tx)) = (choice, ctx.tx) {
        let _ = tx.send(Command::SyncResolve {
            path: item.path,
            choice,
        });
    }
    if close_now {
        state.item = None;
    }
}

impl ShellView {
    pub(super) fn render_sync_conflicts_box(
        &self,
        ui: &mut Ui<'_>,
        conflicts: &[SyncConflictItem],
    ) -> (Option<Command>, Option<SyncConflictItem>) {
        let p = self.palette;
        let mut resolve_cmd = None;
        let mut inspect_item = None;
        let bg = c_alpha(p.error, if p.is_dark() { 0.12 } else { 0.06 });

        ui.column()
            .w_fill()
            .p(16.0)
            .gap(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(bg)
            .show(|ui| {
                let hdr = format!(
                    "检测到 {} 处配置冲突（已暂停自动写入，请选择保留哪一版）：",
                    conflicts.len()
                );
                label(ui, type_scale::BODY, p.error, hdr).w_fill();
                for item in conflicts {
                    let local_s = truncate_preview(&item.local_preview, 6, 320);
                    let remote_s = truncate_preview(&item.remote_preview, 6, 320);
                    hairline_h(ui, &p);
                    ui.column().w_fill().gap(6.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .show(|ui| {
                                ui.column().w_fill().min_w(180.0).gap(2.0).show(|ui| {
                                    mono_text(ui, p.text_primary, &item.path).w_fill();
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        conflict_meta(item, ""),
                                    );
                                });
                                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                    if ui.button("完整对比").ghost().clicked() {
                                        inspect_item = Some(item.clone());
                                    }
                                    if let Some(ch) = resolve_btns(ui, false) {
                                        resolve_cmd = Some(Command::SyncResolve {
                                            path: item.path.clone(),
                                            choice: ch,
                                        });
                                    }
                                });
                            });
                        if !local_s.is_empty() || !remote_s.is_empty() {
                            conflict_diff_pair(
                                ui,
                                &p,
                                (&local_s, &remote_s),
                                (8.0, 3.0, size::COMPACT_TRACK_RADIUS, false),
                            );
                        }
                    });
                }
            });
        (resolve_cmd, inspect_item)
    }
}
