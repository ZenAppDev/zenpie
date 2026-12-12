//! 全局底部悬浮 `预览 Diff` 暂存台（5 态状态机与 `Presence` 进出场渲染）。

use std::time::Duration;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::{IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Styled,
    TestSupportExt as _, Window, div, px, svg,
};

use super::AppShell;
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    LeadingOpacitySpec, StatusTone, ZpButton, sample_leading_opacity, scale_shadows,
};
use crate::ui::state::{DesktopModel, DirtyAgentSummary, LastAppliedSyncNotice};

/// 全局悬浮 `预览 Diff` 暂存台的 5 态内容快照（供 `Presence` 140ms 退场期保留真实内容）。
#[derive(Clone)]
pub(super) enum StagingBarSnapshot {
    Dirty {
        agents: Vec<DirtyAgentSummary>,
        total_changes: usize,
        has_drift: bool,
    },
    Applying,
    Applied(LastAppliedSyncNotice),
}

/// 挑选最优先用于 `预览 Diff` 命令的已接管 Agent（优先当前选中的有待写入项的 Agent）。
fn primary_diff_agent_id(model: &DesktopModel) -> Option<String> {
    model
        .selected_agent()
        .filter(|a| {
            a.is_managed() && (model.agent_pending_count(&a.agent_id) > 0 || a.pending_sync)
        })
        .map(|a| a.agent_id.clone())
        .or_else(|| {
            model
                .pending_assignments()
                .first()
                .map(|p| p.agent_id.clone())
        })
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .find(|a| a.pending_sync)
                .map(|a| a.agent_id.clone())
        })
        .or_else(|| {
            model
                .selected_agent()
                .filter(|a| a.is_managed())
                .map(|a| a.agent_id.clone())
        })
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .next()
                .map(|a| a.agent_id.clone())
        })
}

/// 暂存台 `Presence` 采样输入。
pub(super) struct StagingBarInput {
    pub(super) palette_open: bool,
    pub(super) sync_modal_open: bool,
    pub(super) sync_applying: bool,
    pub(super) dirty_agents: Vec<DirtyAgentSummary>,
    pub(super) total_staged_changes: usize,
    pub(super) last_applied_sync: Option<LastAppliedSyncNotice>,
    pub(super) reduced_motion: bool,
}

/// 暂存台 `Presence` 采样结果。
pub(super) struct SampledStagingBar {
    pub(super) snapshot: Option<StagingBarSnapshot>,
    pub(super) present: bool,
    pub(super) progress: f32,
    pub(super) opacity: f32,
}

impl AppShell {
    /// 打开待写入配置的 `SyncDiffModal`（优先脏 Agent，否则回退至主受管 Agent）。
    pub fn open_staging_diff(&mut self, cx: &mut Context<Self>) {
        let opened = self
            .store
            .update(cx, |s, cx| s.open_pending_sync_diff(None, cx));
        if opened {
            return;
        }
        let target_agent = primary_diff_agent_id(self.store.read(cx).model());
        if let Some(agent_id) = target_agent {
            self.store
                .update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
        } else {
            self.show_toast("暂无已接管的 Agent，无法预览变更", StatusTone::Warn, cx);
        }
    }

    /// 采样全局悬浮暂存台 5 态状态机与 `Presence` 动画进度。
    pub(super) fn sample_staging_bar(
        &mut self,
        input: StagingBarInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SampledStagingBar {
        let StagingBarInput {
            palette_open,
            sync_modal_open,
            sync_applying,
            dirty_agents,
            total_staged_changes,
            last_applied_sync,
            reduced_motion,
        } = input;
        let m = zp_tokens(cx).motion;
        let live_staging_snapshot = if palette_open || (sync_modal_open && !sync_applying) {
            None
        } else if sync_applying {
            Some(StagingBarSnapshot::Applying)
        } else if !dirty_agents.is_empty() {
            let has_drift = dirty_agents.iter().any(|d| d.has_drift);
            Some(StagingBarSnapshot::Dirty {
                agents: dirty_agents,
                total_changes: total_staged_changes,
                has_drift,
            })
        } else {
            last_applied_sync.map(StagingBarSnapshot::Applied)
        };
        if let Some(ref snap) = live_staging_snapshot {
            self.last_staging_snapshot = Some(snap.clone());
        }
        let present = live_staging_snapshot.is_some();
        let dur = if reduced_motion {
            Duration::ZERO
        } else if present {
            m.toast_enter
        } else {
            m.toast_exit
        };
        let easing = m.gpui_ease_out();
        let presence = Presence::new("shell-staging-presence", present)
            .transition(Transition::new(dur).easing(easing.clone()))
            .sample(window, cx);
        if !presence.should_render() {
            self.last_staging_snapshot = None;
        }
        let progress = presence.progress.clamp(0.0, 1.0);
        let opacity = sample_leading_opacity(
            "shell-staging",
            LeadingOpacitySpec {
                present,
                enter_dur: m.toast_enter,
                exit_dur: m.toast_exit,
                easing,
                reduced_motion,
            },
            window,
            cx,
        );
        let snapshot = presence
            .should_render()
            .then(|| live_staging_snapshot.or_else(|| self.last_staging_snapshot.clone()))
            .flatten();
        SampledStagingBar {
            snapshot,
            present,
            progress,
            opacity,
        }
    }

    pub(super) fn render_staging_bar(
        &self,
        snapshot: StagingBarSnapshot,
        interactive: bool,
        progress: f32,
        opacity: f32,
        right_inset: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let has_drift = matches!(
            &snapshot,
            StagingBarSnapshot::Dirty {
                has_drift: true,
                ..
            }
        );
        let mut base_shadows = tokens.shadow.overlay_shadows();
        if has_drift && let Some(ring) = base_shadows.first_mut() {
            ring.color = c.warn_line;
        }
        let shadows = scale_shadows(&base_shadows, opacity.powi(3));

        let (bg, dot_color) = match &snapshot {
            StagingBarSnapshot::Dirty {
                has_drift: true, ..
            } => (c.slab.blend(c.warn_soft), c.warn),
            StagingBarSnapshot::Dirty {
                has_drift: false, ..
            } => (c.slab, c.warn),
            StagingBarSnapshot::Applying => (c.slab, c.ink_3),
            StagingBarSnapshot::Applied(_) => (c.slab, c.live),
        };

        let mut pill = h_flex()
            .id("shell-staging-bar")
            .relative()
            .top(px(14.0 * (1.0 - progress)))
            .opacity(opacity)
            .h(tokens.height.dense_row)
            .px(tokens.spacing.md)
            .rounded(tokens.radius.lg)
            .bg(bg)
            .shadow(shadows)
            .items_center()
            .gap(tokens.spacing.sm)
            .when(interactive, |this| {
                this.on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
            })
            .child(
                div()
                    .size(tokens.layout.status_dot_size)
                    .rounded(tokens.radius.full)
                    .flex_shrink_0()
                    .bg(dot_color),
            );

        match snapshot {
            StagingBarSnapshot::Dirty {
                agents,
                total_changes,
                has_drift,
            } => {
                let visible_icons = agents.iter().take(4);
                let overflow_agents = agents.len().saturating_sub(4);
                let status_text = if has_drift {
                    format!("存在外部改动冲突，{total_changes} 处待处理")
                } else {
                    format!("{total_changes} 处配置待写入")
                };
                let preview_label = if has_drift {
                    "处理冲突 Diff"
                } else {
                    "预览 Diff"
                };

                pill = pill
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .children(visible_icons.map(|agent| {
                                svg()
                                    .path(agent_icon_path(&agent.plugin_id))
                                    .size(px_to_rems(13.0))
                                    .text_color(c.ink_2)
                                    .flex_shrink_0()
                            }))
                            .when(overflow_agents > 0, |this| {
                                this.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("+{overflow_agents}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(if has_drift { c.warn_fg } else { c.ink })
                            .zp_text(tokens.typography.control, &fonts)
                            .zp_tabular_nums()
                            .child(status_text),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(tokens.spacing.md)
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    .child(
                        ZpButton::new("shell-staging-discard")
                            .ghost()
                            .small()
                            .radius(tokens.radius.sm)
                            .label("撤销暂存")
                            .disabled(!interactive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store
                                    .update(cx, |s, cx| s.discard_all_staged_changes(cx));
                            })),
                    )
                    .child(
                        ZpButton::new("shell-staging-preview")
                            .primary()
                            .small()
                            .radius(tokens.radius.sm)
                            .label(preview_label)
                            .tooltip(if cfg!(target_os = "macos") {
                                "预览 Diff（⌘⇧D）"
                            } else {
                                "预览 Diff（Ctrl+Shift+D）"
                            })
                            .disabled(!interactive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_staging_diff(cx);
                            })),
                    );
            }
            StagingBarSnapshot::Applying => {
                pill = pill.child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.control, &fonts)
                        .child("正在写入配置…"),
                );
            }
            StagingBarSnapshot::Applied(notice) => {
                let done_text = if notice.is_unsync {
                    format!("已解除接管 {}", notice.agent_name)
                } else {
                    format!("已写入 {}", notice.agent_name)
                };
                let rollback_plugin = notice.plugin_id.clone();
                let rollback_snap = notice.snapshot_id.clone();

                pill = pill
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.control, &fonts)
                            .child(done_text),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(tokens.spacing.md)
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    .child(
                        ZpButton::new("shell-staging-rollback")
                            .ghost()
                            .small()
                            .radius(tokens.radius.sm)
                            .label("还原快照")
                            .disabled(!interactive)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let pid = rollback_plugin.clone();
                                let sid = rollback_snap.clone();
                                this.store.update(cx, |s, cx| {
                                    let _ = s.rollback_agent_sync(&pid, Some(sid), cx);
                                    s.clear_last_applied_sync(cx);
                                });
                            })),
                    )
                    .child(
                        ZpButton::new("shell-staging-dismiss")
                            .icon_only()
                            .radius(tokens.radius.sm)
                            .icon(IconName::Close)
                            .disabled(!interactive)
                            .tooltip("关闭提示")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| s.clear_last_applied_sync(cx));
                            })),
                    );
            }
        }

        let pill_el = if interactive {
            pill.test_support().into_any_element()
        } else {
            pill.into_any_element()
        };

        div()
            .id("shell-staging-wrap")
            .absolute()
            .left_0()
            .right(right_inset)
            .bottom(tokens.spacing.lg)
            .flex()
            .justify_center()
            .child(pill_el)
    }
}
