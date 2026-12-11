//! 全局浮层辅助与 Toast 生命周期管理（3.5s 悬停可暂停倒计时、`Presence` 进出场、阴影缩放）。

use std::time::{Duration, Instant};

use gpui_kit::base::{Presence, PresencePhase, Transition};
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AsyncApp, BoxShadow, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Rems, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _,
    Window, div, px,
};

use super::AppShell;
use crate::theme::zp_tokens;
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, StatusTone, crisp_exit_easing, opacity_leads_motion,
};

/// 非错误 Toast 默认自动淡出倒计时（3.5s，悬停时暂停）。
pub(super) const TOAST_AUTO_DISMISS_DURATION: Duration = Duration::from_millis(3_500);

/// 指针离开 Toast 后保留的最短剩余展示时间，避免离开瞬间立刻消失。
const TOAST_HOVER_RESUME_MIN: Duration = Duration::from_millis(500);

/// Toast 退场动画时长（140ms `ease-out`）。
pub(super) const TOAST_EXIT_DURATION: Duration = Duration::from_millis(140);

/// 落盘完成态悬浮暂存台自动收起时长（4s）。
const APPLIED_SYNC_BAR_DURATION: Duration = Duration::from_secs(4);

/// 按透明度缩放浮层投影，避免淡入/淡出过渡期投影穿透半透明底面形成暗块。
#[inline]
pub(super) fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let factor = strength.clamp(0.0, 1.0);
    shadows
        .iter()
        .cloned()
        .map(|mut s| {
            s.color.a *= factor;
            s
        })
        .collect()
}

/// Toast 渲染参数快照。
pub(super) struct ToastRenderState {
    pub(super) msg: SharedString,
    pub(super) tone: StatusTone,
    pub(super) progress: f32,
    pub(super) opacity: f32,
    pub(super) right_inset: Pixels,
    pub(super) bottom: Rems,
}

/// Toast `Presence` 采样结果。
pub(super) struct SampledToast {
    pub(super) toast: Option<(SharedString, StatusTone)>,
    pub(super) progress: f32,
    pub(super) opacity: f32,
}

impl AppShell {
    /// 仅同步壳层浮层互斥、落盘完成态倒计时与 Toast 生命周期（不依赖天体仪是否在当前页可见）。
    pub(super) fn sync_shell_overlay_and_toast_from_store(&mut self, cx: &mut Context<Self>) {
        let (store_toast, applied_at_ms) = {
            let model = self.store.read(cx).model();
            (
                model.toast.clone(),
                model.last_applied_sync().map(|n| n.applied_at_ms),
            )
        };

        match applied_at_ms {
            Some(ts) if ts != self.last_seen_applied_at_ms => {
                self.last_seen_applied_at_ms = ts;
                self.applied_sync_clear_task =
                    Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                        cx.background_executor()
                            .timer(APPLIED_SYNC_BAR_DURATION)
                            .await;
                        let _ = this.update(cx, |shell, cx| {
                            if shell.last_seen_applied_at_ms == ts {
                                shell
                                    .store
                                    .update(cx, |s, cx| s.clear_last_applied_sync(cx));
                                shell.applied_sync_clear_task = None;
                            }
                        });
                    }));
            }
            None if self.applied_sync_clear_task.is_some() => {
                self.applied_sync_clear_task = None;
            }
            _ => {}
        }

        match store_toast {
            Some(toast) if toast.id != self.last_store_toast_id => {
                self.last_store_toast_id = toast.id;
                self.shell_toast = None;
                self.last_toast_snapshot =
                    Some((SharedString::from(toast.message.clone()), toast.tone));
                self.arm_toast_lifecycle(toast.tone, cx);
            }
            None if self.shell_toast.is_none() && self.toast_auto_dismiss_task.is_some() => {
                self.reset_toast_timers();
            }
            _ => {}
        }
    }

    pub(super) fn reset_toast_timers(&mut self) {
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_hovered = false;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
    }

    pub(super) fn arm_toast_lifecycle(&mut self, tone: StatusTone, cx: &mut Context<Self>) {
        self.toast_gen = self.toast_gen.wrapping_add(1);
        self.toast_exiting = false;
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
        if tone != StatusTone::Err && !self.toast_hovered {
            self.schedule_toast_auto_dismiss(cx);
        }
    }

    fn schedule_toast_auto_dismiss(&mut self, cx: &mut Context<Self>) {
        let generation = self.toast_gen;
        let wait = self.toast_remaining;
        self.toast_timer_started_at = Some(Instant::now());
        self.toast_auto_dismiss_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |shell, cx| {
                if shell.toast_gen == generation && !shell.toast_hovered {
                    shell.begin_toast_exit(cx);
                }
            });
        }));
    }

    /// 触发当前 Toast 退出（由 `gpui_kit::base::Presence` 驱动 140ms 淡出退场，`reduced_motion` 下立即卸载）。
    pub fn begin_toast_exit(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.active_toast(cx) else {
            return;
        };
        self.last_toast_snapshot = Some(current);
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_hovered = false;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
        self.shell_toast = None;
        self.store.update(cx, |s, cx| s.dismiss_toast(cx));
        if self.effective_reduced_motion(cx) {
            self.toast_exiting = false;
            self.last_toast_snapshot = None;
        } else {
            self.toast_exiting = true;
        }
        cx.notify();
    }

    /// 更新 Toast 指针悬停态（悬停时暂停 3.5s 自动淡出计时，移开后恢复倒计时）。
    pub fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.toast_hovered == hovered {
            return;
        }
        self.toast_hovered = hovered;
        if hovered {
            if let Some(started) = self.toast_timer_started_at.take() {
                self.toast_remaining = self
                    .toast_remaining
                    .saturating_sub(started.elapsed())
                    .max(TOAST_HOVER_RESUME_MIN);
            }
            self.toast_auto_dismiss_task = None;
        } else if !self.toast_exiting
            && let Some((_, tone)) = self.active_toast(cx)
            && tone != StatusTone::Err
        {
            self.schedule_toast_auto_dismiss(cx);
        }
    }

    /// 显示一条底部确认提示条（非错误提示自动启动 3.5s 悬停可暂停倒计时）。
    pub fn show_toast(
        &mut self,
        message: impl Into<SharedString>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        let msg = message.into();
        self.shell_toast = Some((msg.clone(), tone));
        self.last_toast_snapshot = Some((msg, tone));
        self.arm_toast_lifecycle(tone, cx);
        cx.notify();
    }

    /// 立即关闭当前底部提示条并取消自动淡出计时器。
    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        let had_exiting = self.toast_exiting;
        self.reset_toast_timers();
        self.toast_exiting = false;
        self.last_toast_snapshot = None;
        let had_shell = self.shell_toast.take().is_some();
        self.store.update(cx, |s, cx| s.dismiss_toast(cx));
        if had_shell || had_exiting {
            cx.notify();
        }
    }

    /// 读取当前应展示的底部提示条（壳体提示优先于旧仓库提示）。
    pub fn active_toast(&self, cx: &App) -> Option<(SharedString, StatusTone)> {
        if let Some(toast) = self.shell_toast.clone() {
            return Some(toast);
        }
        self.store
            .read(cx)
            .model()
            .toast
            .as_ref()
            .map(|t| (SharedString::from(t.message.clone()), t.tone))
    }

    /// 采样 Toast `Presence` 进出场状态（220ms `ease-out` 进 / 140ms `ease-out` 出，可中途打断）。
    pub(super) fn sample_toast(
        &mut self,
        reduced_motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SampledToast {
        let m = zp_tokens(cx).motion;
        let active_toast = self.active_toast(cx);
        if let Some(ref current) = active_toast {
            self.last_toast_snapshot = Some(current.clone());
        }
        let present = active_toast.is_some();
        let dur = if reduced_motion {
            Duration::ZERO
        } else if present {
            m.toast_enter
        } else {
            TOAST_EXIT_DURATION
        };
        let easing = if present {
            m.gpui_ease_out()
        } else {
            crisp_exit_easing()
        };
        let presence = Presence::new("shell-toast-presence", present)
            .transition(Transition::new(dur).easing(easing))
            .sample(window, cx);
        self.toast_exiting = matches!(presence.phase, PresencePhase::Exiting);
        if !presence.should_render() {
            self.last_toast_snapshot = None;
        }
        let toast = presence
            .should_render()
            .then(|| active_toast.or_else(|| self.last_toast_snapshot.clone()))
            .flatten();
        let progress = presence.progress.clamp(0.0, 1.0);
        let opacity = if present {
            opacity_leads_motion(progress)
        } else {
            progress
        };
        SampledToast {
            toast,
            progress,
            opacity,
        }
    }

    /// 渲染全局底部居中 28px Toast（最高 Z 层级；悬浮暂存台或抽屉打开时自动抬高至 68px 零重叠）。
    pub(super) fn render_toast(
        &self,
        state: ToastRenderState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ToastRenderState {
            msg,
            tone,
            progress,
            opacity,
            right_inset,
            bottom,
        } = state;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));
        let dot_color = match tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };
        div()
            .id("shell-toast-wrap")
            .test_support()
            .absolute()
            .left_0()
            .right(right_inset)
            .bottom(bottom)
            .flex()
            .justify_center()
            .child(
                h_flex()
                    .id("shell-toast-dismiss")
                    .relative()
                    .top(px(14.0 * (1.0 - progress)))
                    .opacity(opacity)
                    .max_w(px_to_rems(460.0))
                    .h(tokens.height.control)
                    .px(tokens.spacing.md)
                    .rounded(tokens.radius.md)
                    .bg(c.ink)
                    .shadow(shadows)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .on_hover(cx.listener(|this, &hovered, _, cx| {
                        this.set_toast_hovered(hovered, cx);
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.begin_toast_exit(cx);
                    }))
                    .when_some(dot_color, |this, dc| {
                        this.child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .flex_shrink_0()
                                .bg(dc),
                        )
                    })
                    .child(
                        OverflowTooltipText::new("shell-toast-msg", msg)
                            .role(tokens.typography.control)
                            .color(c.ink_inv),
                    ),
            )
    }
}
