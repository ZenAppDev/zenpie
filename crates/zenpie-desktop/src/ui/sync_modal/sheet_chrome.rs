//! `SyncDiffModal` 的顶栏、多脏 Agent 切换栏与底栏操作区无状态子视图。

use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, div, svg,
};

use super::helpers::{maybe_test_target, sync_confirm_button_label};
use super::{DismissCallback, SyncDiffModal};
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, ZpButton, ZpButtonVariant};
use crate::ui::state::{DesktopStore, DirtyAgentSummary};

/// Proof Sheet 顶栏：Agent 单色品牌图标 + 标题/主配置路径 + 关闭按钮。
#[derive(IntoElement)]
pub(super) struct SheetHeader {
    pub(super) render_modal_id: ElementId,
    pub(super) plugin_id: String,
    pub(super) title_text: String,
    pub(super) primary_path: Option<String>,
    pub(super) file_count: usize,
    pub(super) applying: bool,
    pub(super) closing: bool,
    pub(super) store: Entity<DesktopStore>,
    pub(super) on_dismiss: Option<DismissCallback>,
}

impl RenderOnce for SheetHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let render_modal_id = self.render_modal_id;
        let close_store = self.store;
        let close_dismiss = self.on_dismiss;

        let close_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "close-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "close"))
                        .icon_only()
                        .icon(IconName::Close)
                        .disabled(self.applying || self.closing)
                        .tooltip("关闭预览（Esc）")
                        .on_click(move |_: &ClickEvent, window, cx| {
                            SyncDiffModal::dismiss(&close_store, &close_dismiss, window, cx);
                        }),
                ),
            !self.closing,
        );

        h_flex()
            .w_full()
            .min_h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_start()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                svg()
                                    .path(agent_icon_path(&self.plugin_id))
                                    .size(px_to_rems(15.0))
                                    .text_color(c.ink)
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.headline, &fonts)
                                    .child(self.title_text),
                            ),
                    )
                    .when_some(self.primary_path, |this, path| {
                        this.child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    OverflowTooltipText::new(
                                        (render_modal_id.clone(), "header-path"),
                                        path,
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .flex_1(),
                                )
                                .when(self.file_count > 1, |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .zp_tabular_nums()
                                            .child(format!("共 {} 个文件", self.file_count)),
                                    )
                                }),
                        )
                    }),
            )
            .child(close_btn)
    }
}

/// 多脏 Agent 切换栏（存在 2 个及以上待写入 Agent 时显式平铺，支持单模态连续审阅）。
#[derive(IntoElement)]
pub(super) struct DirtyAgentsBar {
    pub(super) render_modal_id: ElementId,
    pub(super) current_agent_id: String,
    pub(super) dirty_agents: Vec<DirtyAgentSummary>,
    pub(super) applying: bool,
    pub(super) closing: bool,
    pub(super) store: Entity<DesktopStore>,
}

impl RenderOnce for DirtyAgentsBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let switch_store = self.store;
        let current_agent_id = self.current_agent_id;
        let switch_modal_id = self.render_modal_id.clone();
        let applying = self.applying;
        let closing = self.closing;

        let bar = h_flex()
            .id((self.render_modal_id, "dirty-agents-bar"))
            .w_full()
            .h(px_to_rems(36.0))
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .gap(tokens.spacing.md)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .overflow_hidden()
            .children(self.dirty_agents.into_iter().map(move |dirty| {
                let is_current = dirty.agent_id == current_agent_id;
                let target_id = dirty.agent_id.clone();
                let st = switch_store.clone();
                let btn_id = (
                    switch_modal_id.clone(),
                    SharedString::from(format!("dirty-agent:{}", dirty.agent_id)),
                );
                let tab_el = h_flex()
                    .id(btn_id)
                    .relative()
                    .h_full()
                    .px(tokens.spacing.xs)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .flex_shrink_0()
                    .text_color(if is_current { c.ink } else { c.ink_3 })
                    .zp_text(tokens.typography.control, &fonts)
                    .when(!is_current && !applying && !closing, |el| {
                        el.hover(move |s| s.text_color(c.ink_2))
                            .on_click(move |_, _, cx| {
                                let id = target_id.clone();
                                st.update(cx, |s, cx| {
                                    let _ = s.open_pending_sync_diff(Some(&id), cx);
                                });
                            })
                    })
                    .child(
                        svg()
                            .path(agent_icon_path(&dirty.plugin_id))
                            .size(px_to_rems(12.0))
                            .text_color(if is_current { c.ink } else { c.ink_3 })
                            .flex_shrink_0(),
                    )
                    .child(div().whitespace_nowrap().child(dirty.name))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(if dirty.has_drift { c.warn_fg } else { c.ink_3 })
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(dirty.change_count.to_string()),
                    )
                    .when(is_current, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    });
                maybe_test_target(tab_el, !closing)
            }));
        maybe_test_target(bar, !closing)
    }
}

/// 内凹 `bench` 底栏：还原接入前快照 + 取消 + 确认写入。
#[derive(IntoElement)]
pub(super) struct SheetFooter {
    pub(super) render_modal_id: ElementId,
    pub(super) plugin_id: String,
    pub(super) is_unsync: bool,
    pub(super) applying: bool,
    pub(super) can_apply: bool,
    pub(super) has_snapshot: bool,
    pub(super) closing: bool,
    pub(super) store: Entity<DesktopStore>,
    pub(super) on_dismiss: Option<DismissCallback>,
}

impl RenderOnce for SheetFooter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let render_modal_id = self.render_modal_id;
        let view_id = window.current_view();
        let rollback_armed_state = window.use_keyed_state(
            SharedString::from(format!("sync-sheet-rollback-armed:{}", self.plugin_id)),
            cx,
            |_, _| false,
        );
        if self.closing && *rollback_armed_state.read(cx) {
            rollback_armed_state.update(cx, |armed, _| {
                *armed = false;
            });
        }
        let rollback_armed = *rollback_armed_state.read(cx);
        let cancel_armed = rollback_armed_state.clone();
        let apply_armed = rollback_armed_state.clone();
        let cancel_store = self.store.clone();
        let cancel_dismiss = self.on_dismiss.clone();
        let apply_store = self.store.clone();
        let rollback_store = self.store;
        let rollback_dismiss = self.on_dismiss;
        let rollback_plugin_id = self.plugin_id;
        let confirm_label = sync_confirm_button_label(self.is_unsync, self.applying);
        let apply_btn_width = px_to_rems(112.0).to_pixels(window.rem_size());

        let cancel_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "cancel-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "cancel"))
                        .ghost()
                        .label("取消")
                        .disabled(self.applying || self.closing)
                        .on_click(move |_: &ClickEvent, window, cx| {
                            cancel_armed.update(cx, |armed, _| *armed = false);
                            SyncDiffModal::dismiss(&cancel_store, &cancel_dismiss, window, cx);
                        }),
                ),
            !self.closing,
        );

        let apply_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "apply-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "apply"))
                        .primary()
                        .fixed_width(apply_btn_width)
                        .label(confirm_label)
                        .disabled(!self.can_apply || self.closing)
                        .on_click(move |_: &ClickEvent, _, cx| {
                            apply_armed.update(cx, |armed, _| *armed = false);
                            apply_store.update(cx, |s, cx| {
                                if s.apply_sync_diff(cx) && s.model().is_demo() {
                                    s.reset_sync_drift_decisions(cx);
                                }
                            });
                        }),
                ),
            !self.closing,
        );

        let rollback_control = if self.has_snapshot {
            let rollback_btn = ZpButton::new((render_modal_id.clone(), "rollback"))
                .with_variant(if rollback_armed {
                    ZpButtonVariant::Danger
                } else {
                    ZpButtonVariant::Ghost
                })
                .confirm_pending(rollback_armed)
                .fixed_width(px_to_rems(116.0).to_pixels(window.rem_size()))
                .label(if rollback_armed {
                    "确认还原快照"
                } else {
                    "还原接入前快照"
                })
                .disabled(self.applying || self.closing)
                .on_click(move |_: &ClickEvent, window, cx| {
                    if !*rollback_armed_state.read(cx) {
                        rollback_armed_state.update(cx, |armed, cx| {
                            *armed = true;
                            cx.notify();
                        });
                        cx.notify(view_id);
                        return;
                    }
                    rollback_armed_state.update(cx, |armed, cx| {
                        *armed = false;
                        cx.notify();
                    });
                    let rolled_back = rollback_store.update(cx, |s, cx| {
                        s.rollback_agent_sync(&rollback_plugin_id, None, cx)
                    });
                    if rolled_back {
                        SyncDiffModal::dismiss(&rollback_store, &rollback_dismiss, window, cx);
                    }
                    cx.notify(view_id);
                });
            maybe_test_target(
                div()
                    .id((render_modal_id, "rollback-slot"))
                    .flex_shrink_0()
                    .child(rollback_btn),
                !self.closing,
            )
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("写入前自动备份快照")
                .into_any_element()
        };

        h_flex()
            .w_full()
            .min_h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .bg(c.bench)
            .border_t_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(rollback_control)
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(cancel_btn)
                    .child(apply_btn),
            )
    }
}
