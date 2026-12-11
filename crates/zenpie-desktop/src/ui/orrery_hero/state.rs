//! `OrreryHeroView` 的状态同步、遥测预览、动画步进、VSync 调度与交互事件分发。

use std::collections::HashMap;
#[cfg(test)]
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
use gpui_kit::RenderImage;
use gpui_kit::{Bounds, Context, Pixels, Window, point, px, size};

use crate::orrery::{
    AgentOrreryMeta, CameraPose, HitRegion, HitTarget, NodeStatus, OrrerySceneInput,
    OrrerySimulation, RouteRequest, VernierSpring,
};

use super::format::{format_tps_readout, sanitize_non_negative_tps};
use super::{
    HIGH_REFRESH_DT_THRESHOLD_SECS, HOVER_TRANSITION_WINDOW, MAX_FRAME_DT_SECS,
    MAX_RECENT_CALLS_DISPLAY, OrreryCallRecord, OrreryHeroEvent, OrreryHeroView,
    PROMOTION_POST_INPUT_HOLD,
};

impl OrreryHeroView {
    /// 同步上游业务场景（严格仅显示激活对象，约 300ms 平滑淡入淡出与等距重排；等值输入短路不触发重绘）。
    pub fn sync_scene(&mut self, input: &OrrerySceneInput, cx: &mut Context<Self>) {
        if self.last_scene_input.as_ref() == Some(input) {
            return;
        }
        self.last_scene_input = Some(input.clone());
        self.simulation.sync_scene(input);
        cx.notify();
    }

    /// 发射一条真实网关请求驱动的连续路由（`reduced_motion` 下返回 `false`）。
    pub fn launch_route(&mut self, request: RouteRequest, cx: &mut Context<Self>) -> bool {
        let launched = self.simulation.launch_route(request);
        if launched {
            self.record_interaction();
            cx.notify();
        }
        launched
    }

    /// 更新当前全局真实 TPS 读数（仅在值变化时驱动 `VernierSpring`，收起/展开不触发指针运动）。
    pub fn set_tps(&mut self, tps: f64, cx: &mut Context<Self>) {
        let sanitized = sanitize_non_negative_tps(tps);
        if (self.base_tps - sanitized).abs() <= 1e-6 {
            return;
        }
        self.base_tps = sanitized;
        if self.preview_tps.is_none() && self.canvas_hover_preview_tps.is_none() {
            self.apply_effective_tps_target();
            cx.notify();
        }
    }

    /// 悬停预览指定 Agent 的 TPS 读数；传入 `None` 恢复全局主读数（等值短路不触发重绘）。
    pub fn set_preview_tps(&mut self, preview: Option<f64>, cx: &mut Context<Self>) {
        let sanitized = preview.map(sanitize_non_negative_tps);
        let unchanged = match (self.preview_tps, sanitized) {
            (None, None) => true,
            (Some(a), Some(b)) => (a - b).abs() <= 1e-6,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.preview_tps = sanitized;
        self.apply_effective_tps_target();
        cx.notify();
    }

    /// 悬停预览指定 Agent 的首字延迟（ms）；传入 `None` 恢复基线或画布悬停值（等值短路不触发重绘）。
    pub fn set_preview_ttft(&mut self, preview: Option<u32>, cx: &mut Context<Self>) {
        if self.preview_ttft == preview {
            return;
        }
        self.preview_ttft = preview;
        cx.notify();
    }

    /// 批量设置各 Agent 的悬停遥测元数据（TPS / 首字延迟），悬停画布节点时自动驱动游标弹簧与 TTFT。
    pub fn set_agent_metas(
        &mut self,
        metas: HashMap<String, AgentOrreryMeta>,
        cx: &mut Context<Self>,
    ) {
        if self.agent_metas == metas {
            return;
        }
        self.agent_metas = metas;
        self.sync_canvas_hover_preview_from_metas();
        cx.notify();
    }

    /// 更新单个 Agent 的悬停遥测元数据。
    pub fn set_agent_meta(
        &mut self,
        agent_id: impl Into<String>,
        meta: AgentOrreryMeta,
        cx: &mut Context<Self>,
    ) {
        let id = agent_id.into();
        if self.agent_metas.get(&id) == Some(&meta) {
            return;
        }
        self.agent_metas.insert(id, meta);
        self.sync_canvas_hover_preview_from_metas();
        cx.notify();
    }

    /// 从外部（如工作台侧栏悬停）高亮指定 Agent 的导管与连接密钥池；传入 `None` 恢复选中 Agent。
    pub fn set_hovered_agent(&mut self, agent_id: Option<String>, cx: &mut Context<Self>) {
        if self.simulation.set_hovered_agent(agent_id) {
            self.hover_changed_at = Some(Instant::now());
            self.record_interaction();
            cx.notify();
        }
    }

    /// 设定游标刻度尺满量程基准（默认 200 TPS）。
    pub fn set_tps_scale_max(&mut self, max_tps: f64, cx: &mut Context<Self>) {
        if !max_tps.is_finite() || max_tps <= 0.0 || (self.tps_scale_max - max_tps).abs() <= 1e-6 {
            return;
        }
        self.tps_scale_max = max_tps;
        cx.notify();
    }

    /// 更新展开态底部展示的真实调用记录列表（最多保留最近 3 条；等值短路不触发重绘）。
    pub fn set_recent_calls(&mut self, mut calls: Vec<OrreryCallRecord>, cx: &mut Context<Self>) {
        calls.truncate(MAX_RECENT_CALLS_DISPLAY);
        if self.recent_calls == calls {
            return;
        }
        self.recent_calls = calls;
        cx.notify();
    }

    /// 更新左侧仪表展示的真实首字延迟（ms）；传入 `None` 时回退到最近调用记录或显示 `—`。
    pub fn set_ttft_ms(&mut self, ttft_ms: Option<u64>, cx: &mut Context<Self>) {
        if self.ttft_ms != ttft_ms {
            self.ttft_ms = ttft_ms;
            cx.notify();
        }
    }

    /// 更新左侧仪表展示的可用密钥与总密钥计数（`available / total`）；未设置时由激活密钥池自动推导。
    pub fn set_key_counts(&mut self, available: usize, total: usize, cx: &mut Context<Self>) {
        let next = Some((available, total));
        if self.key_counts != next {
            self.key_counts = next;
            cx.notify();
        }
    }

    /// 清除显式密钥计数覆盖，恢复由已同步场景自动聚合。
    pub fn clear_key_counts(&mut self, cx: &mut Context<Self>) {
        if self.key_counts.take().is_some() {
            cx.notify();
        }
    }

    /// 更新指定 Agent 在天体仪上的对象级状态色（如冲突 `Err`、待同步 `Warn`）。
    pub fn set_agent_status(&mut self, agent_id: &str, status: NodeStatus, cx: &mut Context<Self>) {
        let current = self
            .simulation
            .agent_statuses()
            .get(agent_id)
            .copied()
            .unwrap_or(NodeStatus::Neutral);
        if current == status {
            return;
        }
        self.simulation.set_agent_status(agent_id, status);
        cx.notify();
    }

    /// 批量替换 Agent 在天体仪上的对象级状态色映射（等值短路不触发重绘）。
    pub fn set_agent_statuses(
        &mut self,
        statuses: HashMap<String, NodeStatus>,
        cx: &mut Context<Self>,
    ) {
        if self.simulation.agent_statuses() == &statuses {
            return;
        }
        self.simulation.set_agent_statuses(statuses);
        cx.notify();
    }

    /// 读取当前显式设置的首字延迟（ms）。
    #[must_use]
    pub fn ttft_ms(&self) -> Option<u64> {
        self.ttft_ms
    }

    /// 读取当前悬停预览的首字延迟（ms）。
    #[must_use]
    pub fn preview_ttft(&self) -> Option<u32> {
        self.preview_ttft
    }

    /// 读取当前实际生效的首字延迟读数（ms，综合外部预览、画布悬停预览与全局基线）。
    #[must_use]
    pub fn effective_ttft_ms(&self) -> Option<u64> {
        if let Some(ms) = self.preview_ttft {
            return Some(u64::from(ms));
        }
        if let Some(tps) = self.preview_tps
            && tps <= 0.0
        {
            return None;
        }
        if let Some(canvas_ttft) = self.canvas_hover_preview_ttft {
            return canvas_ttft.map(u64::from);
        }
        if let Some(tps) = self.canvas_hover_preview_tps
            && tps <= 0.0
        {
            return None;
        }
        self.ttft_ms
            .or_else(|| self.recent_calls.first().map(|r| r.latency_ms))
    }

    /// 读取当前显式设置的密钥计数 `(available, total)`。
    #[must_use]
    pub fn key_counts(&self) -> Option<(usize, usize)> {
        self.key_counts
    }

    /// 切换镜头姿态（收起 360ms / 展开 440ms，`ease-drawer`；不改变 TPS 读数，指针保持静止）。
    pub fn set_pose(&mut self, pose: CameraPose, cx: &mut Context<Self>) {
        if self.simulation.pose() == pose {
            return;
        }
        self.simulation.set_pose(pose);
        self.record_interaction();
        cx.emit(OrreryHeroEvent::PoseChanged(pose));
        cx.notify();
    }

    /// 在展开态与操作态之间切换，并触发 `on_pose_change` 与 `OrreryHeroEvent::PoseChanged`。
    pub fn toggle_pose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.simulation.pose() {
            CameraPose::Expanded => CameraPose::Operational,
            CameraPose::Operational => CameraPose::Expanded,
        };
        self.simulation.set_pose(next);
        self.record_interaction();
        cx.emit(OrreryHeroEvent::PoseChanged(next));
        if let Some(cb) = self.on_pose_change.clone() {
            cb(next, window, cx);
        }
        cx.notify();
    }

    /// 设置或清除 `reduced_motion` 显式覆盖（`None` 表示跟随系统 `cx.reduce_motion()`）。
    pub fn set_reduced_motion(&mut self, reduced_motion: Option<bool>, cx: &mut Context<Self>) {
        let effective = reduced_motion.unwrap_or_else(|| cx.reduce_motion());
        if self.reduced_motion_override == reduced_motion
            && self.simulation.reduced_motion() == effective
        {
            return;
        }
        self.reduced_motion_override = reduced_motion;
        self.apply_effective_reduced_motion(effective);
        cx.notify();
    }

    /// 立即完成一次性开场动画（主要用于无头测试或直接展示稳态）。
    pub fn complete_startup(&mut self, cx: &mut Context<Self>) {
        self.simulation.complete_startup();
        cx.notify();
    }

    /// 以确定性步长 `dt_secs` 推进天体仪仿真与游标指针物理积分（供测试与逐帧步进使用）。
    pub fn tick(&mut self, dt_secs: f64, viewport_width: f64, cx: &mut Context<Self>) {
        let rm = self.simulation.reduced_motion();
        self.simulation.step(dt_secs, viewport_width);
        self.tps_spring.step(dt_secs, rm);
        if dt_secs.is_finite() && dt_secs > 0.0 {
            let delta = Duration::from_secs_f64(dt_secs);
            if let Some(at) = self.last_interaction_at {
                self.last_interaction_at = at
                    .checked_sub(delta)
                    .filter(|shifted| shifted.elapsed() < PROMOTION_POST_INPUT_HOLD);
            }
            if let Some(at) = self.hover_changed_at {
                self.hover_changed_at = at
                    .checked_sub(delta)
                    .filter(|shifted| shifted.elapsed() < HOVER_TRANSITION_WINDOW);
            }
        }
        self.last_frame_instant = Some(Instant::now());
        cx.notify();
    }

    /// 当前目标镜头姿态。
    #[must_use]
    pub fn pose(&self) -> CameraPose {
        self.simulation.pose()
    }

    /// 当前姿态参数 `m ∈ [0, 1]`（0 为展开，1 为操作）。
    #[must_use]
    pub fn morph_m(&self) -> f64 {
        self.simulation.morph_m()
    }

    /// 当前由 `m` 推导的 Hero 高度（px：344 ↔ 86）。
    #[must_use]
    pub fn hero_height(&self) -> f64 {
        self.simulation.hero_height()
    }

    /// 当前是否处于减少动态效果模式。
    #[must_use]
    pub fn is_reduced_motion(&self) -> bool {
        self.simulation.reduced_motion()
    }

    /// 当前是否需要继续调度下一帧动画（失焦休眠或 `reduced_motion` 静态下返回 `false`，真正 0 FPS / 0 CPU）。
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.window_active && self.should_animate()
    }

    /// 当前窗口是否处于前台聚焦状态（失焦时天体仪进入 0 FPS 休眠，零 CPU/GPU 占用）。
    #[must_use]
    pub fn is_window_active(&self) -> bool {
        self.window_active
    }

    /// 当前是否处于高频原生 VSync（60–120Hz）活跃动画状态（开场、姿态过渡、弹簧未整定、路由/星芒/涟漪或悬停过渡）。
    #[must_use]
    pub fn is_high_rate_animating(&self) -> bool {
        self.needs_high_rate_frame()
    }

    #[cfg(test)]
    pub(crate) fn last_frame_dot_quads(&self) -> usize {
        self.shared.borrow().last_frame_dot_quads
    }

    #[cfg(test)]
    pub(crate) fn last_frame_dynamic_quads(&self) -> usize {
        self.shared.borrow().last_frame_dynamic_quads
    }

    #[cfg(test)]
    pub(crate) fn backdrop_rebuild_count(&self) -> usize {
        self.shared.borrow().backdrop.rebuild_count
    }

    #[cfg(test)]
    pub(crate) fn cached_backdrop_image(&self) -> Option<Arc<RenderImage>> {
        self.shared.borrow().backdrop.image.clone()
    }

    #[cfg(test)]
    pub(crate) fn breathing_veil_rebuild_count(&self) -> usize {
        self.shared.borrow().breathing_veil.rebuild_count
    }

    #[cfg(test)]
    pub(crate) fn cached_breathing_veil_image(&self) -> Option<Arc<RenderImage>> {
        self.shared.borrow().breathing_veil.image.clone()
    }

    #[cfg(test)]
    pub(crate) fn set_ema_frame_dt_for_test(&mut self, dt_secs: f64) {
        self.ema_frame_dt_secs = dt_secs;
    }

    /// 当前游标指针显示的 TPS 数值。
    #[must_use]
    pub fn tps_display(&self) -> f64 {
        self.tps_spring.display_value()
    }

    /// 当前游标指针的目标 TPS 数值。
    #[must_use]
    pub fn tps_target(&self) -> f64 {
        self.tps_spring.target()
    }

    /// 游标指针是否已整定静止。
    #[must_use]
    pub fn tps_is_settled(&self) -> bool {
        self.tps_spring.is_settled()
    }

    /// 格式化后的 TPS 主读数字符串（运动中平滑滚动，静止后输出精确整数或一位小数）。
    #[must_use]
    pub fn formatted_tps(&self) -> String {
        format_tps_readout(&self.tps_spring)
    }

    /// 当前在途路由数量。
    #[must_use]
    pub fn active_route_count(&self) -> usize {
        self.simulation.active_route_count()
    }

    /// 当前悬停命中的天体仪对象。
    #[must_use]
    pub fn hovered_target(&self) -> Option<&HitTarget> {
        self.hovered_target.as_ref()
    }

    /// 最近一帧记录的点击命中区域快照。
    #[must_use]
    pub fn last_hit_regions(&self) -> Vec<HitRegion> {
        self.shared.borrow().last_hit_regions.clone()
    }

    /// 最近一帧记录的左下角调用记录行命中区域快照（`(request_id, 画布局部 Bounds)`）。
    #[must_use]
    pub fn last_call_hit_regions(&self) -> Vec<(String, Bounds<Pixels>)> {
        self.shared
            .borrow()
            .last_call_hit_regions
            .iter()
            .map(|r| {
                (
                    r.request_id.clone(),
                    Bounds::new(
                        point(px(r.x0 as f32), px(r.y0 as f32)),
                        size(px((r.x1 - r.x0) as f32), px((r.y1 - r.y0) as f32)),
                    ),
                )
            })
            .collect()
    }

    /// 只读访问底层数学仿真引擎。
    #[must_use]
    pub fn simulation(&self) -> &OrrerySimulation {
        &self.simulation
    }

    /// 只读访问底层游标刻度尺二阶阻尼振子。
    #[must_use]
    pub fn vernier_spring(&self) -> &VernierSpring {
        &self.tps_spring
    }

    fn apply_effective_tps_target(&mut self) {
        let target = self
            .preview_tps
            .or(self.canvas_hover_preview_tps)
            .unwrap_or(self.base_tps);
        let prev_target = self.tps_spring.target();
        let rm = self.simulation.reduced_motion();
        self.tps_spring.set_target(target, rm);
        if (target - prev_target).abs() > 1e-6 {
            self.record_interaction();
        }
    }

    fn sync_canvas_hover_preview_from_metas(&mut self) {
        let hovered_agent_id = match &self.hovered_target {
            Some(HitTarget::Agent(id)) => Some(id.as_str()),
            _ => None,
        };
        if let Some(id) = hovered_agent_id
            && let Some(meta) = self.agent_metas.get(id).copied()
        {
            self.canvas_hover_preview_tps = Some(sanitize_non_negative_tps(meta.tps));
            self.canvas_hover_preview_ttft = Some(meta.ttft_ms);
        } else {
            self.canvas_hover_preview_tps = None;
            self.canvas_hover_preview_ttft = None;
        }
        self.apply_effective_tps_target();
    }

    pub(super) fn apply_effective_reduced_motion(&mut self, reduced_motion: bool) {
        if self.simulation.reduced_motion() != reduced_motion {
            self.simulation.set_reduced_motion(reduced_motion);
        }
        if reduced_motion {
            self.tps_spring.step(0.0, true);
            self.last_frame_instant = None;
            self.hover_changed_at = None;
            self.last_interaction_at = None;
            self.cruise_skip_next = false;
        }
    }

    fn record_interaction(&mut self) {
        if !self.simulation.reduced_motion() {
            self.last_interaction_at = Some(Instant::now());
        }
    }

    fn is_hover_transition_active(&self) -> bool {
        self.hover_changed_at
            .is_some_and(|changed| changed.elapsed() < HOVER_TRANSITION_WINDOW)
    }

    fn is_promotion_hold_active(&self) -> bool {
        !self.simulation.reduced_motion()
            && self
                .last_interaction_at
                .is_some_and(|at| at.elapsed() < PROMOTION_POST_INPUT_HOLD)
    }

    fn needs_high_rate_frame(&self) -> bool {
        if self.simulation.reduced_motion() {
            // reduced_motion 下开场、姿态过渡、公转与游标弹簧全部直切/静止。
            let pose_in_flight =
                (self.simulation.morph_m() - self.simulation.pose().target_morph()).abs() > 1e-6;
            !self.simulation.startup_complete() || pose_in_flight || !self.tps_spring.is_settled()
        } else {
            self.simulation.has_high_rate_activity()
                || !self.tps_spring.is_settled()
                || self.is_hover_transition_active()
                || self.is_promotion_hold_active()
        }
    }

    pub(super) fn should_animate(&self) -> bool {
        if self.simulation.reduced_motion() {
            self.needs_high_rate_frame()
        } else {
            true
        }
    }

    pub(super) fn advance_wall_clock(&mut self) {
        if self
            .hover_changed_at
            .is_some_and(|changed| changed.elapsed() >= HOVER_TRANSITION_WINDOW)
        {
            self.hover_changed_at = None;
        }
        if self
            .last_interaction_at
            .is_some_and(|at| at.elapsed() >= PROMOTION_POST_INPUT_HOLD)
        {
            self.last_interaction_at = None;
        }
        if !self.window_active || !self.should_animate() {
            self.last_frame_instant = None;
            return;
        }
        let now = Instant::now();
        let dt = match self.last_frame_instant {
            Some(prev) => now
                .saturating_duration_since(prev)
                .as_secs_f64()
                .clamp(0.0, MAX_FRAME_DT_SECS),
            None => 0.0,
        };
        self.last_frame_instant = Some(now);
        if dt > 0.0 {
            // 仅用连续原生 VSync 帧间隔平滑估计屏幕刷新率（用于 120Hz ProMotion 巡航 2 分频锁 60fps）
            if (0.004..=0.05).contains(&dt) && self.needs_high_rate_frame() {
                self.ema_frame_dt_secs = self.ema_frame_dt_secs * 0.85 + dt * 0.15;
            }
            let width = self.shared.borrow().last_viewport_width;
            let rm = self.simulation.reduced_motion();
            self.simulation.step(dt, width);
            self.tps_spring.step(dt, rm);
        }
    }

    /// 安排下一帧原生 VSync 回调：
    /// - 失焦或 `reduced_motion` 静态：零排帧、零定时器（真正 0 FPS / 0% CPU / 0% GPU）；
    /// - 聚焦高频活跃态：全速原生 VSync（60/120Hz）；
    /// - 聚焦静默巡航态：原生 VSync 锁帧（彻底消除 33ms/50ms 非对齐定时器的 30fps/20fps 抖动；
    ///   若检测到 >90Hz ProMotion 屏则按精确整数 2 分频稳锁 60fps）。
    pub(super) fn schedule_vsync_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.window_active || !self.should_animate() || self.frame_scheduled {
            return;
        }
        self.frame_scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.frame_scheduled = false;
                this.window_active = window.is_window_active();
                if !this.window_active || !this.should_animate() {
                    this.last_frame_instant = None;
                    this.cruise_skip_next = false;
                    return;
                }
                if !this.needs_high_rate_frame()
                    && this.ema_frame_dt_secs < HIGH_REFRESH_DT_THRESHOLD_SECS
                {
                    this.cruise_skip_next = !this.cruise_skip_next;
                    if this.cruise_skip_next {
                        // 120Hz ProMotion 静默巡航：跳过奇数帧，立即挂载下一 VSync（精准 60fps 零抖动）
                        this.schedule_vsync_frame(window, cx);
                        return;
                    }
                } else {
                    this.cruise_skip_next = false;
                }
                cx.notify();
            });
        });
    }

    pub(super) fn handle_hit_click(
        &mut self,
        target: HitTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.record_interaction();
        match target {
            HitTarget::Pool(pool_id) => {
                cx.emit(OrreryHeroEvent::PoolClicked(pool_id.clone()));
                if let Some(cb) = self.on_pool_click.clone() {
                    cb(&pool_id, window, cx);
                }
            }
            HitTarget::Agent(agent_id) => {
                cx.emit(OrreryHeroEvent::AgentClicked(agent_id.clone()));
                if let Some(cb) = self.on_agent_click.clone() {
                    cb(&agent_id, window, cx);
                }
            }
            HitTarget::Tool(tool_id) => {
                cx.emit(OrreryHeroEvent::ToolClicked(tool_id.clone()));
                if let Some(cb) = self.on_tool_click.clone() {
                    cb(&tool_id, window, cx);
                }
            }
            HitTarget::Core => {
                self.toggle_pose(window, cx);
            }
        }
    }

    pub(super) fn handle_call_record_click(
        &mut self,
        request_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.record_interaction();
        cx.emit(OrreryHeroEvent::CallRecordClicked(request_id.clone()));
        if let Some(cb) = self.on_call_record_click.clone() {
            cb(&request_id, window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_hovered_call_id(&mut self, next: Option<String>, cx: &mut Context<Self>) {
        if self.hovered_call_id == next {
            return;
        }
        self.hovered_call_id = next.clone();
        self.shared.borrow_mut().last_hovered_call_id = next;
        self.hover_changed_at = Some(Instant::now());
        self.record_interaction();
        cx.notify();
    }

    pub(super) fn set_hovered_target(
        &mut self,
        next: Option<HitTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hovered_target == next {
            return;
        }
        let prev_agent = match &self.hovered_target {
            Some(HitTarget::Agent(id)) => Some(id.clone()),
            _ => None,
        };
        let next_agent = match &next {
            Some(HitTarget::Agent(id)) => Some(id.clone()),
            _ => None,
        };
        self.hovered_target = next.clone();
        self.shared.borrow_mut().last_hovered_target = next;
        self.hover_changed_at = Some(Instant::now());
        self.record_interaction();

        if prev_agent != next_agent {
            self.simulation.set_hovered_agent(next_agent.clone());
            self.sync_canvas_hover_preview_from_metas();
            cx.emit(OrreryHeroEvent::AgentHovered(next_agent.clone()));
            if let Some(cb) = self.on_agent_hover.clone() {
                cb(next_agent.as_deref(), window, cx);
            }
        }
        cx.notify();
    }
}
