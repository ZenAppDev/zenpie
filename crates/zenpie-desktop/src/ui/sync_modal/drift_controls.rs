//! `SyncDiffModal` 的外部手改漂移（Drift）冲突决议横幅与错误横幅子视图。

use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::{
    App, ClickEvent, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, Styled, TestSupportExt as _, Window, div,
};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, ZpButton};
use crate::ui::state::DesktopStore;

/// 外部手改漂移（Drift）逐文件决议横幅（提供保留本机手改 / 覆盖此文件按钮）。
#[derive(IntoElement)]
pub(super) struct DriftBanner {
    modal_id: ElementId,
    drift_path: String,
    busy: bool,
    store: Entity<DesktopStore>,
}

impl DriftBanner {
    pub(super) fn new(
        modal_id: ElementId,
        drift_path: impl Into<String>,
        busy: bool,
        store: Entity<DesktopStore>,
    ) -> Self {
        Self {
            modal_id,
            drift_path: drift_path.into(),
            busy,
            store,
        }
    }
}

impl RenderOnce for DriftBanner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let modal_id = self.modal_id;
        let skip_store = self.store.clone();
        let overwrite_store = self.store;
        let skip_path = self.drift_path.clone();
        let overwrite_path = self.drift_path.clone();

        v_flex()
            .id((modal_id.clone(), "drift-banner"))
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .bg(c.warn_soft)
            .border_b_1()
            .border_color(c.warn_line)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px_to_rems(14.0))
                            .text_color(c.warn_fg)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.name, &fonts)
                            .child("检测到受管文件已被本机手动修改，已暂停自动覆盖"),
                    ),
            )
            .child(
                OverflowTooltipText::new((modal_id.clone(), "drift-path"), self.drift_path)
                    .role(tokens.typography.mono)
                    .color(c.warn_fg)
                    .w_full(),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .id((modal_id.clone(), "drift-skip-slot"))
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                ZpButton::new((modal_id.clone(), "drift-skip"))
                                    .secondary()
                                    .label("保留本机手改（跳过此文件）")
                                    .disabled(self.busy)
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let target = skip_path.clone();
                                        skip_store.update(cx, |s, cx| {
                                            s.skip_drifted_sync_file(&target, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id((modal_id.clone(), "drift-overwrite-slot"))
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                ZpButton::new((modal_id, "drift-overwrite"))
                                    .ghost()
                                    .label("仍用 ZenPie 覆盖此文件")
                                    .disabled(self.busy)
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let target = overwrite_path.clone();
                                        overwrite_store.update(cx, |s, cx| {
                                            s.overwrite_drifted_sync_file(&target, cx);
                                        });
                                    }),
                            ),
                    ),
            )
    }
}

/// 非漂移冲突时的事实错误提示横幅（使用 AA 对比度 `err_fg`）。
#[derive(IntoElement)]
pub(super) struct SyncErrorBanner {
    modal_id: ElementId,
    message: String,
}

impl SyncErrorBanner {
    pub(super) fn new(modal_id: ElementId, message: impl Into<String>) -> Self {
        Self {
            modal_id,
            message: message.into(),
        }
    }
}

impl RenderOnce for SyncErrorBanner {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        h_flex()
            .id((self.modal_id, "error-banner"))
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .gap(tokens.spacing.sm)
            .bg(c.err_soft)
            .border_b_1()
            .border_color(c.err_line)
            .items_center()
            .child(
                Icon::new(IconName::CircleAlert)
                    .size(px_to_rems(14.0))
                    .text_color(c.err_fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(self.message),
            )
    }
}
