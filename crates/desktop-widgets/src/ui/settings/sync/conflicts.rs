use cpui::{Key, Ui};
use zenpie_api::SyncResolutionChoice;
use super::sheets::{SyncConflictModalState, SyncDrawerCtx};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer_sized, hairline_h, label, mono_text,
    scroll_column,
};
use crate::ui::motion::motion_for;

pub fn render_sync_conflict_sheet(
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
