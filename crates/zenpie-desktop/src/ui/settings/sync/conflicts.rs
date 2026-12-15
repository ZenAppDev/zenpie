//! 多设备同步冲突提示卡片与完整对比抽屉。

use cpui::{Key, Ui};
use zenpie_api::{SyncConflictItem, SyncResolutionChoice};

use super::sheets::{SyncConflictModalState, SyncDrawerCtx};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, drawer_header_bar, floating_page_drawer_sized, hairline_h, label, mono_text,
    scroll_column,
};
use crate::ui::motion::motion_for;
use crate::ui::settings::truncate_preview;

impl ShellView {
    /// 渲染页内冲突提示与快捷二选一操作区。
    pub(super) fn render_sync_conflicts_box(
        &self,
        ui: &mut Ui<'_>,
        conflicts: &[SyncConflictItem],
    ) -> (Option<Command>, Option<SyncConflictItem>) {
        let p = self.palette;
        let mut resolve_cmd: Option<Command> = None;
        let mut inspect_item: Option<SyncConflictItem> = None;

        ui.column()
            .w_fill()
            .p(16.0)
            .gap(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c_alpha(p.error, if p.is_dark() { 0.12 } else { 0.06 }))
            .children(|ui| {
                label(
                    ui,
                    type_scale::BODY,
                    p.error,
                    format!(
                        "检测到 {} 处配置冲突（已暂停自动写入，请选择保留哪一版）：",
                        conflicts.len()
                    ),
                )
                .w_fill();

                for citem in conflicts {
                    let local_snip = truncate_preview(&citem.local_preview, 6, 320);
                    let remote_snip = truncate_preview(&citem.remote_preview, 6, 320);

                    hairline_h(ui, &p);
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.column().w_fill().min_w(180.0).gap(2.0).children(|ui| {
                                    mono_text(ui, p.text_primary, &citem.path).w_fill();
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "本机版本 {} · 远程版本 {}",
                                            citem
                                                .local_hash
                                                .as_deref()
                                                .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                                            citem
                                                .remote_hash
                                                .as_deref()
                                                .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                                        ),
                                    );
                                });
                                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                    if ui.button("完整对比").ghost().clicked() {
                                        inspect_item = Some(citem.clone());
                                    }
                                    if ui.button("保留本机版本").outline().clicked() {
                                        resolve_cmd = Some(Command::SyncResolve {
                                            path: citem.path.clone(),
                                            choice: SyncResolutionChoice::KeepLocal,
                                        });
                                    }
                                    if ui.button("使用远程版本").outline().clicked() {
                                        resolve_cmd = Some(Command::SyncResolve {
                                            path: citem.path.clone(),
                                            choice: SyncResolutionChoice::AcceptRemote,
                                        });
                                    }
                                });
                            });

                        if !local_snip.is_empty() || !remote_snip.is_empty() {
                            ui.row().w_fill().gap(8.0).children(|ui| {
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .p(8.0)
                                    .gap(3.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "本机版本内容",
                                        );
                                        mono_text(
                                            ui,
                                            p.text_primary,
                                            if local_snip.is_empty() {
                                                "（本机版本已删除或为空）"
                                            } else {
                                                local_snip.as_str()
                                            },
                                        )
                                        .w_fill();
                                    });
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .p(8.0)
                                    .gap(3.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "远程版本内容",
                                        );
                                        mono_text(
                                            ui,
                                            p.text_primary,
                                            if remote_snip.is_empty() {
                                                "（远程版本已删除或为空）"
                                            } else {
                                                remote_snip.as_str()
                                            },
                                        )
                                        .w_fill();
                                    });
                            });
                        }
                    });
                }
            });

        (resolve_cmd, inspect_item)
    }
}

/// 渲染冲突完整对比右侧浮动抽屉。
pub(super) fn render_sync_conflict_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConflictModalState,
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-sync-conflict-drawer",
        if state.item.is_some() { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    let Some(item) = state.item.clone() else {
        return;
    };
    if progress <= 0.0 {
        return;
    }

    let slide_offset = 24.0 * (1.0 - progress);
    let mut resolve_choice: Option<SyncResolutionChoice> = None;
    let mut close_now = false;

    let drawer = floating_page_drawer_sized(ui, p, 680.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "配置冲突完整对比", None).clicked() {
            close_now = true;
        }
        ui.column()
            .w_fill()
            .px(20.0)
            .pt(14.0)
            .pb(10.0)
            .gap(4.0)
            .children(|ui| {
                mono_text(ui, p.text_primary, &item.path);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "本机版本 {} · 远程版本 {}（已暂停自动写入，请选择保留哪一版）",
                        item.local_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                        item.remote_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                    ),
                )
                .w_fill();
            });
        hairline_h(ui, p);

        scroll_column(ui).px(20.0).py(14.0).children(|ui| {
            ui.row().w_fill().gap(10.0).children(|ui| {
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .p(10.0)
                    .gap(6.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.surface_container_high))
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "本机版本内容");
                        mono_text(
                            ui,
                            p.text_primary,
                            if item.local_preview.trim().is_empty() {
                                "（本机版本已删除或为空）"
                            } else {
                                item.local_preview.as_str()
                            },
                        )
                        .w_fill()
                        .selectable();
                    });

                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .p(10.0)
                    .gap(6.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.surface_container_high))
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "远程版本内容");
                        mono_text(
                            ui,
                            p.text_primary,
                            if item.remote_preview.trim().is_empty() {
                                "（远程版本已删除或为空）"
                            } else {
                                item.remote_preview.as_str()
                            },
                        )
                        .w_fill()
                        .selectable();
                    });
            });
        });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                if ui.button("暂不处理").ghost().clicked() {
                    close_now = true;
                }
                ui.row().items_center().gap(8.0).children(|ui| {
                    if ui.button("保留本机版本").outline().clicked() {
                        resolve_choice = Some(SyncResolutionChoice::KeepLocal);
                        close_now = true;
                    }
                    if ui.button("使用远程版本").primary().clicked() {
                        resolve_choice = Some(SyncResolutionChoice::AcceptRemote);
                        close_now = true;
                    }
                });
            });
    });

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(choice) = resolve_choice
        && let Some(sender) = ctx.tx
    {
        let _ = sender.send(Command::SyncResolve {
            path: item.path,
            choice,
        });
    }
    if close_now {
        state.item = None;
    }
}
