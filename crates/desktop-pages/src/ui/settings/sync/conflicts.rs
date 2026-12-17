


use cpui::Ui;
use zenpie_api::{SyncConflictItem, SyncResolutionChoice};

use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mono_text,
};
use crate::ui::settings::truncate_preview;

impl ShellView {
    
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
