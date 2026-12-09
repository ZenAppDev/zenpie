//! 天体仪（Orrery）Hero 的 GPUI 单画布渲染器。
//!
//! 严格遵循 `docs/specs/orrery.md` 与 `DESIGN.md`：
//! - 单一 `canvas()` 元素逐帧绘制全部宇宙几何（点阵用 `paint_quad`，环/导管/路由用 `PathBuilder` + `paint_path`，标签与读数用 `WindowTextSystem::shape_line`）；
//! - 严禁 glow、blur、径向光晕与毛玻璃，严禁核心圆形底座/徽章/环绕光环；
//! - 所有色值仅来自 `crate::theme::zp_colors(cx)` 与 `crate::orrery::math::OrreryPalette::{light, dark}`，不出现裸 hex/rgb 字面量；
//! - 展开态（344px）与操作态（86px）共用同一套几何投影与 `morph_m ∈ [0, 1]` 参数，收起 360ms / 展开 440ms（`ease-drawer`）；
//! - 姿态切换按钮锚定在右上角固定坐标（不漂移）；
//! - 主读数使用唯一一处 `Geist Pixel Square`（展开 32px / 操作 24px）配 `VernierSpring` 驱动的游标刻度尺；
//! - `reduced_motion` 下完全静止且停止调度 `on_next_frame`，静态零 CPU 占用。

use std::cell::RefCell;
use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::IconName;
use gpui_kit::{
    App, BorderStyle, Bounds, Context, EventEmitter, Font, FontWeight, Hitbox, HitboxBehavior,
    Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, PathBuilder, Pixels, Point, Render, Rgba, SharedString, Styled,
    TestSupportExt as _, TextAlign, TextRun, Window, canvas, div, fill, font, outline, point, px,
    size,
};

use crate::orrery::{
    CameraPose, CorePointProjected, CubicBezier2D, HitRegion, HitTarget, MatrixDot, NodeStatus,
    OPERATIONAL_SLAB_WIDTH_PX, OrreryFrame, OrreryPalette, OrrerySimulation, ProjectedAgent,
    ProjectedPool, ProjectedRoute, ProjectedTool, RgbaColor, RingId, RingSnapshot, RouteRequest,
    Vec2, VernierSpring, snap_to_device_pixel, vernier_metrics,
};
use crate::theme::{FontFamilies, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ColorTokens, DesignTokens, ThemeMode};
use crate::ui::components::ZpButton;

/// 默认游标刻度尺上限（TPS）。实际读数超过此值时自动温和扩容，保证指针不过界裁切。
const DEFAULT_TPS_SCALE_MAX: f64 = 200.0;

/// 游标刻度尺总刻度数（31 格 × 4px 步距 - 2.5px = 121.5px，稳妥落入 176px 实面内）。
const VERNIER_TICK_COUNT: usize = 31;

/// 游标刻度尺主刻度间隔（每 5 格一主刻度）。
const VERNIER_MAJOR_EVERY: usize = 5;

/// 展开态底部最多展示的真实调用记录条数。
const MAX_RECENT_CALLS_DISPLAY: usize = 3;

/// 单帧时间增量安全上限（秒），避免系统休眠恢复时产生巨幅跳变。
const MAX_FRAME_DT_SECS: f64 = 0.10;

/// 椭圆背景视场分级层数（纯色同心椭圆带，零模糊/零光晕）。
const BACKDROP_ELLIPSE_BANDS: usize = 14;

/// 环弧分段批次数量（用于按前后景深 `ring-back / ring-mid / ring-front` 分级描边）。
const RING_ARC_SEGMENTS: usize = 48;

/// 三次贝塞尔曲线拟合四分之一圆/椭圆的经典控制点系数 `4/3 * (√2 - 1)`。
const ELLIPSE_KAPPA: f64 = 0.552_284_749_830_793_6;

type StringCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type PoseCallback = Rc<dyn Fn(CameraPose, &mut Window, &mut App)>;

/// 天体仪交互事件（供父视图通过 `cx.subscribe` 订阅）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrreryHeroEvent {
    /// 点击模型密钥池行星（用于跳转模型页并打开该供应商详情抽屉）。
    PoolClicked(String),
    /// 点击西侧子午弧上的 Agent 像素节点。
    AgentClicked(String),
    /// 点击 II/III 环上的工具星点。
    ToolClicked(String),
    /// 镜头姿态切换（展开 ↔ 操作）。
    PoseChanged(CameraPose),
}

/// 展开态左下角展示的真实调用记录摘要（严格遵循 Real Event Rule，仅由真实追踪事件填充）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrreryCallRecord {
    /// 稳定请求标识。
    pub id: SharedString,
    /// 发起请求的 Agent 名称。
    pub agent_label: SharedString,
    /// 命中的模型密钥池名称。
    pub pool_label: SharedString,
    /// 真实耗时（毫秒）。
    pub latency_ms: u64,
    /// 对象级状态色语义。
    pub status: NodeStatus,
}

impl OrreryCallRecord {
    /// 创建一条真实调用记录摘要。
    #[must_use]
    pub fn new(
        id: impl Into<SharedString>,
        agent_label: impl Into<SharedString>,
        pool_label: impl Into<SharedString>,
        latency_ms: u64,
        status: NodeStatus,
    ) -> Self {
        Self {
            id: id.into(),
            agent_label: agent_label.into(),
            pool_label: pool_label.into(),
            latency_ms,
            status,
        }
    }
}

/// 在 `prepaint` / `paint` 与鼠标命中之间共享的轻量帧缓存（复用点阵缓冲区，零每帧堆分配）。
struct CanvasSharedState {
    dot_buffer: Vec<MatrixDot>,
    last_bounds: Bounds<Pixels>,
    last_hit_regions: Vec<HitRegion>,
    last_viewport_width: f64,
}

impl Default for CanvasSharedState {
    fn default() -> Self {
        Self {
            dot_buffer: Vec::with_capacity(4096),
            last_bounds: Bounds::default(),
            last_hit_regions: Vec::new(),
            last_viewport_width: 1200.0,
        }
    }
}

struct OrreryPrepaint {
    hitbox: Hitbox,
    frame: OrreryFrame,
    scale_factor: f64,
}

struct GaugeSnapshot {
    formatted_tps: String,
    vernier_ratio: f64,
    tip_is_live: bool,
    morph_m: f64,
    labels_opacity: f64,
    recent_calls: Vec<OrreryCallRecord>,
    hovered_target: Option<HitTarget>,
}

/// 天体仪 Hero GPUI 视图实体（`Entity<OrreryHeroView>`）。
pub struct OrreryHeroView {
    simulation: OrrerySimulation,
    tps_spring: VernierSpring,
    base_tps: f64,
    preview_tps: Option<f64>,
    tps_scale_max: f64,
    recent_calls: Vec<OrreryCallRecord>,
    hovered_target: Option<HitTarget>,
    reduced_motion_override: Option<bool>,
    last_frame_instant: Option<Instant>,
    frame_scheduled: bool,
    shared: Rc<RefCell<CanvasSharedState>>,
    on_pool_click: Option<StringCallback>,
    on_agent_click: Option<StringCallback>,
    on_tool_click: Option<StringCallback>,
    on_pose_change: Option<PoseCallback>,
}

impl fmt::Debug for OrreryHeroView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrreryHeroView")
            .field("pose", &self.simulation.pose())
            .field("morph_m", &self.simulation.morph_m())
            .field("reduced_motion", &self.simulation.reduced_motion())
            .field("tps_target", &self.tps_spring.target())
            .field("tps_position", &self.tps_spring.position())
            .field("active_routes", &self.simulation.active_route_count())
            .field("hovered_target", &self.hovered_target)
            .finish()
    }
}

impl EventEmitter<OrreryHeroEvent> for OrreryHeroView {}

impl OrreryHeroView {
    /// 创建遵循系统 `reduce_motion` 设置的天体仪视图（默认展开态 344px，TPS = 0）。
    #[must_use]
    pub fn new(cx: &mut Context<Self>) -> Self {
        let reduced_motion = cx.reduce_motion();
        Self::build_inner(reduced_motion, None)
    }

    /// 创建显式指定 `reduced_motion` 标志的天体仪视图（便于确定性测试或用户偏好覆盖）。
    #[must_use]
    pub fn with_reduced_motion(reduced_motion: bool, _cx: &mut Context<Self>) -> Self {
        Self::build_inner(reduced_motion, Some(reduced_motion))
    }

    fn build_inner(reduced_motion: bool, override_flag: Option<bool>) -> Self {
        Self {
            simulation: OrrerySimulation::new(reduced_motion),
            tps_spring: VernierSpring::new(0.0),
            base_tps: 0.0,
            preview_tps: None,
            tps_scale_max: DEFAULT_TPS_SCALE_MAX,
            recent_calls: Vec::new(),
            hovered_target: None,
            reduced_motion_override: override_flag,
            last_frame_instant: None,
            frame_scheduled: false,
            shared: Rc::new(RefCell::new(CanvasSharedState::default())),
            on_pool_click: None,
            on_agent_click: None,
            on_tool_click: None,
            on_pose_change: None,
        }
    }

    /// 构造阶段绑定点击模型密钥池行星回调（通常用于跳转模型页并打开该供应商抽屉）。
    #[must_use]
    pub fn on_pool_click(
        mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_pool_click = Some(Rc::new(handler));
        self
    }

    /// 构造阶段绑定点击西侧 Agent 节点回调。
    #[must_use]
    pub fn on_agent_click(
        mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_agent_click = Some(Rc::new(handler));
        self
    }

    /// 构造阶段绑定点击工具星点回调。
    #[must_use]
    pub fn on_tool_click(
        mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_tool_click = Some(Rc::new(handler));
        self
    }

    /// 构造阶段绑定镜头姿态切换回调。
    #[must_use]
    pub fn on_pose_change(
        mut self,
        handler: impl Fn(CameraPose, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_pose_change = Some(Rc::new(handler));
        self
    }

    /// 运行期替换点击模型密钥池回调。
    pub fn set_on_pool_click(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_pool_click = Some(Rc::new(handler));
    }

    /// 运行期替换点击 Agent 回调。
    pub fn set_on_agent_click(&mut self, handler: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_agent_click = Some(Rc::new(handler));
    }

    /// 运行期替换姿态切换回调。
    pub fn set_on_pose_change(
        &mut self,
        handler: impl Fn(CameraPose, &mut Window, &mut App) + 'static,
    ) {
        self.on_pose_change = Some(Rc::new(handler));
    }

    /// 同步上游业务场景（严格仅显示激活对象，约 300ms 平滑淡入淡出与等距重排）。
    pub fn sync_scene(&mut self, input: &crate::orrery::OrrerySceneInput, cx: &mut Context<Self>) {
        self.simulation.sync_scene(input);
        cx.notify();
    }

    /// 发射一条真实网关请求驱动的连续路由（`reduced_motion` 下返回 `false`）。
    pub fn launch_route(&mut self, request: RouteRequest, cx: &mut Context<Self>) -> bool {
        let launched = self.simulation.launch_route(request);
        if launched {
            cx.notify();
        }
        launched
    }

    /// 更新当前全局真实 TPS 读数（仅在值变化时驱动 `VernierSpring`，收起/展开不触发指针运动）。
    pub fn set_tps(&mut self, tps: f64, cx: &mut Context<Self>) {
        let sanitized = if tps.is_finite() && tps > 0.0 {
            tps
        } else {
            0.0
        };
        if (self.base_tps - sanitized).abs() <= 1e-6 {
            return;
        }
        self.base_tps = sanitized;
        if self.preview_tps.is_none() {
            self.apply_tps_target(sanitized);
            cx.notify();
        }
    }

    /// 悬停预览指定 Agent 的 TPS 读数；传入 `None` 恢复全局主读数。
    pub fn set_preview_tps(&mut self, preview: Option<f64>, cx: &mut Context<Self>) {
        let sanitized = preview.map(|v| if v.is_finite() && v > 0.0 { v } else { 0.0 });
        if self.preview_tps == sanitized {
            return;
        }
        self.preview_tps = sanitized;
        let next_target = sanitized.unwrap_or(self.base_tps);
        self.apply_tps_target(next_target);
        cx.notify();
    }

    /// 设定游标刻度尺满量程基准（默认 200 TPS）。
    pub fn set_tps_scale_max(&mut self, max_tps: f64, cx: &mut Context<Self>) {
        if max_tps.is_finite() && max_tps > 0.0 {
            self.tps_scale_max = max_tps;
            cx.notify();
        }
    }

    /// 更新展开态底部展示的真实调用记录列表（最多保留最近 3 条）。
    pub fn set_recent_calls(&mut self, mut calls: Vec<OrreryCallRecord>, cx: &mut Context<Self>) {
        calls.truncate(MAX_RECENT_CALLS_DISPLAY);
        self.recent_calls = calls;
        cx.notify();
    }

    /// 切换镜头姿态（收起 360ms / 展开 440ms，`ease-drawer`；不改变 TPS 读数，指针保持静止）。
    pub fn set_pose(&mut self, pose: CameraPose, cx: &mut Context<Self>) {
        if self.simulation.pose() == pose {
            return;
        }
        self.simulation.set_pose(pose);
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
        cx.emit(OrreryHeroEvent::PoseChanged(next));
        if let Some(cb) = self.on_pose_change.clone() {
            cb(next, window, cx);
        }
        cx.notify();
    }

    /// 设置或清除 `reduced_motion` 显式覆盖（`None` 表示跟随系统 `cx.reduce_motion()`）。
    pub fn set_reduced_motion(&mut self, reduced_motion: Option<bool>, cx: &mut Context<Self>) {
        self.reduced_motion_override = reduced_motion;
        let effective = reduced_motion.unwrap_or_else(|| cx.reduce_motion());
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

    /// 当前是否需要继续调度下一帧动画（`reduced_motion == true` 且静态时返回 `false`，零空转）。
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.should_animate()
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

    fn apply_tps_target(&mut self, target: f64) {
        let rm = self.simulation.reduced_motion();
        self.tps_spring.set_target(target, rm);
    }

    fn apply_effective_reduced_motion(&mut self, reduced_motion: bool) {
        if self.simulation.reduced_motion() != reduced_motion {
            self.simulation.set_reduced_motion(reduced_motion);
        }
        if reduced_motion {
            self.tps_spring.step(0.0, true);
            self.last_frame_instant = None;
        }
    }

    fn should_animate(&self) -> bool {
        if self.simulation.reduced_motion() {
            // reduced_motion 下开场、姿态过渡、公转与游标弹簧全部直切/静止。
            let pose_in_flight =
                (self.simulation.morph_m() - self.simulation.pose().target_morph()).abs() > 1e-6;
            !self.simulation.startup_complete() || pose_in_flight || !self.tps_spring.is_settled()
        } else {
            // 正常模式下存在 1:2:4 公转、点云三维摆动与 >20s 背景噪声，持续平滑推进。
            true
        }
    }

    fn advance_wall_clock(&mut self) {
        if !self.should_animate() {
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
            let width = self.shared.borrow().last_viewport_width;
            let rm = self.simulation.reduced_motion();
            self.simulation.step(dt, width);
            self.tps_spring.step(dt, rm);
        }
    }

    fn handle_hit_click(&mut self, target: HitTarget, window: &mut Window, cx: &mut Context<Self>) {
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
        }
    }

    fn set_hovered_target(&mut self, next: Option<HitTarget>, cx: &mut Context<Self>) {
        if self.hovered_target != next {
            self.hovered_target = next;
            cx.notify();
        }
    }
}

impl Render for OrreryHeroView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let effective_rm = self
            .reduced_motion_override
            .unwrap_or_else(|| cx.reduce_motion());
        self.apply_effective_reduced_motion(effective_rm);
        self.advance_wall_clock();

        if self.should_animate() && !self.frame_scheduled {
            self.frame_scheduled = true;
            let weak = cx.weak_entity();
            window.on_next_frame(move |_window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.frame_scheduled = false;
                    if this.should_animate() {
                        cx.notify();
                    }
                });
            });
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let hero_h = self.simulation.hero_height() as f32;
        let pose = self.simulation.pose();
        let entity = cx.entity();
        let shared_prepaint = self.shared.clone();
        let shared_paint = self.shared.clone();

        let orrery_canvas = canvas(
            move |bounds, window, cx| {
                let width = f64::from(bounds.size.width).max(320.0);
                let scale_factor = f64::from(window.scale_factor()).max(1.0);
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

                let frame = {
                    let view = entity.read(cx);
                    let frame = view.simulation.project_frame(width, scale_factor);
                    let mut state = shared_prepaint.borrow_mut();
                    state.last_bounds = bounds;
                    state.last_viewport_width = width;
                    state.last_hit_regions.clone_from(&frame.hit_regions);
                    view.simulation.sample_dot_matrix_into(
                        width,
                        scale_factor,
                        &mut state.dot_buffer,
                    );
                    frame
                };

                OrreryPrepaint {
                    hitbox,
                    frame,
                    scale_factor,
                }
            },
            {
                let entity = cx.entity();
                let weak_for_move = cx.weak_entity();
                let weak_for_click = cx.weak_entity();
                move |bounds, prepaint: OrreryPrepaint, window, cx| {
                    let tokens = zp_tokens(cx);
                    let fonts = zp_fonts(cx);
                    let mode = zp_mode(cx);
                    let palette = match mode {
                        ThemeMode::Light => OrreryPalette::light(),
                        ThemeMode::Dark => OrreryPalette::dark(),
                    };

                    let gauge = {
                        let view = entity.read(cx);
                        let effective_max = view
                            .tps_scale_max
                            .max(view.tps_spring.target() * 1.15)
                            .max(1.0);
                        let tip_is_live = view.tps_spring.target() > 0.0
                            || !view.tps_spring.is_settled()
                            || view.simulation.active_route_count() > 0;
                        GaugeSnapshot {
                            formatted_tps: format_tps_readout(&view.tps_spring),
                            vernier_ratio: view.tps_spring.normalized_ratio(
                                0.0,
                                effective_max,
                                false,
                            ),
                            tip_is_live,
                            morph_m: prepaint.frame.morph_m,
                            labels_opacity: prepaint.frame.labels_opacity,
                            recent_calls: view.recent_calls.clone(),
                            hovered_target: view.hovered_target.clone(),
                        }
                    };

                    // 1. 椭圆视场底色（纯色分层椭圆，零光晕/零模糊）
                    paint_void_backdrop(bounds, &palette, window);

                    // 2. 10px 测量点阵 + 操作态左侧 176px 实面与 132px 半色调过渡带
                    {
                        let state = shared_paint.borrow();
                        paint_dot_matrix_and_halftone(
                            bounds,
                            &state.dot_buffer,
                            prepaint.frame.morph_m,
                            &palette,
                            &tokens.colors,
                            window,
                        );
                    }

                    // 3. 三环后半段（depth < 0：在 ZenPie 核心之后）
                    paint_rings_half(bounds.origin, &prepaint.frame, &palette, false, window);

                    // 4. 纪元对齐线（经度差 ≤ 3° 时出现）
                    paint_alignments(bounds.origin, &prepaint.frame, &palette, window);

                    // 5. 水平入口与出口导管曲线（Agent → ZenPie 入口，ZenPie 出口 → 模型池）
                    paint_conduits(
                        bounds.origin,
                        &prepaint.frame,
                        &palette,
                        &tokens.colors,
                        window,
                    );

                    // 6. ZenPie 点云核心（无圆盘底座、无徽章、无环绕星环）
                    paint_core_point_cloud(
                        bounds.origin,
                        &prepaint.frame.core_points,
                        &tokens.colors,
                        window,
                    );

                    // 7. 三环前半段（depth >= 0：在 ZenPie 核心之前）
                    paint_rings_half(bounds.origin, &prepaint.frame, &palette, true, window);

                    // 8. 在途连续请求路由光点与拖尾
                    paint_routes(
                        bounds.origin,
                        &prepaint.frame.routes,
                        &tokens.colors,
                        prepaint.scale_factor,
                        window,
                    );

                    let viewport_w = f64::from(bounds.size.width).max(320.0);

                    // 9. 外环工具星点与调用星芒（II / III 环黄金角）
                    paint_tools(
                        bounds.origin,
                        viewport_w,
                        &prepaint.frame.tools,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        &palette,
                        &tokens,
                        &fonts,
                        window,
                        cx,
                    );

                    // 10. I 环模型密钥池（相位受光球体 + 绕池 Key 卫星 + 可用/总数读数）
                    paint_pools(
                        bounds.origin,
                        viewport_w,
                        &prepaint.frame.pools,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        mode,
                        &palette,
                        &tokens,
                        &fonts,
                        window,
                        cx,
                    );

                    // 11. 西侧子午弧 Agent 方形像素与不漂移标签
                    paint_agents(
                        bounds.origin,
                        &prepaint.frame.agents,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        &tokens,
                        &fonts,
                        window,
                        cx,
                    );

                    // 12. 左侧仪表区：唯一 Geist Pixel Square TPS 主读数 + VernierSpring 游标刻度尺 + 展开态真实调用记录
                    paint_tps_gauge(
                        bounds,
                        &gauge,
                        prepaint.scale_factor,
                        &tokens,
                        &fonts,
                        window,
                        cx,
                    );

                    // 13. 基于每帧命中区域的指针悬停与点击分发（按钮与节点保持原生箭头光标）
                    let hitbox_move = prepaint.hitbox.clone();
                    let shared_move = shared_paint.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if !phase.bubble() {
                            return;
                        }
                        let hit = if hitbox_move.is_hovered(window) {
                            let state = shared_move.borrow();
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            hit_test_regions(&state.last_hit_regions, local)
                        } else {
                            None
                        };
                        let _ = weak_for_move.update(cx, |this, cx| {
                            this.set_hovered_target(hit, cx);
                        });
                    });

                    let hitbox_click = prepaint.hitbox;
                    let shared_click = shared_paint;
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if !phase.bubble()
                            || event.button != MouseButton::Left
                            || !hitbox_click.is_hovered(window)
                        {
                            return;
                        }
                        let hit = {
                            let state = shared_click.borrow();
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            hit_test_regions(&state.last_hit_regions, local)
                        };
                        if let Some(target) = hit {
                            let _ = weak_for_click.update(cx, |this, cx| {
                                this.handle_hit_click(target, window, cx);
                            });
                            cx.stop_propagation();
                        }
                    });
                }
            },
        )
        .size_full();

        let (toggle_label, toggle_icon) = match pose {
            CameraPose::Expanded => ("收起", IconName::ChevronUp),
            CameraPose::Operational => ("展开", IconName::ChevronDown),
        };

        div()
            .id("orrery-hero")
            .test_support()
            .relative()
            .w_full()
            .h(px(hero_h))
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(c.line)
            .child(orrery_canvas)
            // 姿态切换按钮固定在右上角（top = 12px, right = 24px），展开态与操作态坐标完全恒定不漂移。
            .child(
                div()
                    .id("orrery-pose-toggle-slot")
                    .test_support()
                    .absolute()
                    .top(tokens.spacing.md)
                    .right(tokens.spacing.xl)
                    .occlude()
                    .child(
                        ZpButton::new("orrery-pose-toggle")
                            .ghost()
                            .small()
                            .icon(toggle_icon)
                            .label(toggle_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_pose(window, cx);
                            })),
                    ),
            )
    }
}

// ============================================================================
// 纯函数渲染辅助（无副作用、零裸 hex/rgb、零 glow/blur）
// ============================================================================

#[inline]
fn rgba_to_hsla(c: RgbaColor) -> Hsla {
    Hsla::from(Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    })
}

#[inline]
fn lerp_rgba(a: RgbaColor, b: RgbaColor, t: f32) -> RgbaColor {
    let t = t.clamp(0.0, 1.0);
    RgbaColor::new(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

#[inline]
fn status_color(status: NodeStatus, colors: &ColorTokens, fallback: Hsla) -> Hsla {
    match status {
        NodeStatus::Neutral => fallback,
        NodeStatus::Live => colors.live,
        NodeStatus::Warn => colors.warn,
        NodeStatus::Err => colors.err,
    }
}

#[inline]
fn to_window_pt(origin: Point<Pixels>, v: Vec2) -> Point<Pixels> {
    point(origin.x + px(v.x as f32), origin.y + px(v.y as f32))
}

#[inline]
fn square_bounds_centered(origin: Point<Pixels>, center: Vec2, side_px: f64) -> Bounds<Pixels> {
    let half = (side_px * 0.5) as f32;
    let side = side_px as f32;
    Bounds::new(
        point(
            origin.x + px(center.x as f32 - half),
            origin.y + px(center.y as f32 - half),
        ),
        size(px(side), px(side)),
    )
}

fn hit_test_regions(regions: &[HitRegion], pt: Vec2) -> Option<HitTarget> {
    let mut best: Option<(f64, &HitTarget)> = None;
    for region in regions {
        let d = region.center.distance(pt);
        if d <= region.radius_px {
            match best {
                None => best = Some((d, &region.target)),
                Some((best_d, _)) if d < best_d => best = Some((d, &region.target)),
                _ => {}
            }
        }
    }
    best.map(|(_, target)| target.clone())
}

/// 格式化 TPS 主读数：运动期间随指针平滑滚动，整定后返回精确整数或一位小数。
pub(crate) fn format_tps_readout(spring: &VernierSpring) -> String {
    let val = spring.display_value().max(0.0);
    let target = spring.target().max(0.0);
    let use_integer = target >= 10.0 || (target - target.round()).abs() < 0.05;
    if use_integer {
        format!("{}", val.round() as u64)
    } else {
        format!("{val:.1}")
    }
}

/// 用四段三次贝塞尔构造闭合椭圆填充路径。
fn build_filled_ellipse(center: Point<Pixels>, rx: f64, ry: f64) -> Option<gpui_kit::Path> {
    if rx <= 0.25 || ry <= 0.25 {
        return None;
    }
    let cx = f64::from(center.x);
    let cy = f64::from(center.y);
    let kx = rx * ELLIPSE_KAPPA;
    let ky = ry * ELLIPSE_KAPPA;

    let pt = |x: f64, y: f64| point(px(x as f32), px(y as f32));
    let mut builder = PathBuilder::fill();
    builder.move_to(pt(cx + rx, cy));
    builder.cubic_bezier_to(pt(cx, cy - ry), pt(cx + rx, cy - ky), pt(cx + kx, cy - ry));
    builder.cubic_bezier_to(pt(cx - rx, cy), pt(cx - kx, cy - ry), pt(cx - rx, cy - ky));
    builder.cubic_bezier_to(pt(cx, cy + ry), pt(cx - rx, cy + ky), pt(cx - kx, cy + ry));
    builder.cubic_bezier_to(pt(cx + rx, cy), pt(cx + kx, cy + ry), pt(cx + rx, cy + ky));
    builder.close();
    builder.build().ok()
}

/// Layer 0: 绘制铺满整个 Hero 的弱椭圆视场底色（`docs/specs/orrery.md` §3）。
fn paint_void_backdrop(bounds: Bounds<Pixels>, palette: &OrreryPalette, window: &mut Window) {
    window.paint_quad(fill(bounds, rgba_to_hsla(palette.backdrop_edge)));

    let w = f64::from(bounds.size.width);
    let h = f64::from(bounds.size.height);
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    let center = point(
        bounds.origin.x + px((w * f64::from(palette.backdrop_center_x_ratio)) as f32),
        bounds.origin.y + px((h * 0.50) as f32),
    );
    let max_rx = w * f64::from(palette.backdrop_ellipse_width_ratio);
    let max_ry = h * f64::from(palette.backdrop_ellipse_height_ratio);
    let mid_stop = palette.backdrop_mid_stop.clamp(0.1, 0.9);

    // 从外向内逐层叠加纯色椭圆带，还原中心 → mid_stop → 边缘的微弱镜场明暗。
    for band in (0..BACKDROP_ELLIPSE_BANDS).rev() {
        let r_norm = (band as f32 + 1.0) / (BACKDROP_ELLIPSE_BANDS as f32);
        let rgba = if r_norm <= mid_stop {
            let local_t = r_norm / mid_stop;
            lerp_rgba(palette.backdrop_center, palette.backdrop_mid, local_t)
        } else {
            let local_t = (r_norm - mid_stop) / (1.0 - mid_stop);
            lerp_rgba(palette.backdrop_mid, palette.backdrop_edge, local_t)
        };
        let rx = max_rx * f64::from(r_norm);
        let ry = max_ry * f64::from(r_norm);
        if let Some(path) = build_filled_ellipse(center, rx, ry) {
            window.paint_path(path, rgba_to_hsla(rgba));
        }
    }
}

/// Layer 1: 绘制 10px 测量点阵方点与操作态左侧 176px 实面 + 132px 半色调过渡带。
fn paint_dot_matrix_and_halftone(
    bounds: Bounds<Pixels>,
    dots: &[MatrixDot],
    morph_m: f64,
    palette: &OrreryPalette,
    colors: &ColorTokens,
    window: &mut Window,
) {
    let base_dot = rgba_to_hsla(palette.grid_dot);
    let base_alpha = palette.grid_dot.a;
    let origin = bounds.origin;

    // 1. 虚材质点阵（1 / 1.5 / 2 px 锐利方点，含背景噪声、引力透镜与有向涟漪位移/亮度/对象染色）
    for dot in dots {
        let covered_by_solid_slab = morph_m >= 0.99 && dot.position.x <= OPERATIONAL_SLAB_WIDTH_PX;
        if covered_by_solid_slab {
            continue;
        }
        if dot.brightness > 0.015 && dot.halftone_coverage < 0.95 {
            let color = match dot.tint {
                NodeStatus::Neutral => {
                    let alpha = (base_alpha * dot.brightness as f32).clamp(0.0, 0.72);
                    base_dot.alpha(alpha)
                }
                status => {
                    let s_color = status_color(status, colors, base_dot);
                    let ripple_alpha = (base_alpha * 1.4
                        + (dot.brightness as f32 - 0.85).max(0.0) * 0.36)
                        .clamp(base_alpha, 0.75);
                    s_color.alpha(ripple_alpha)
                }
            };
            let rect = square_bounds_centered(origin, dot.position, dot.size.as_px());
            window.paint_quad(fill(rect, color));
        }

        // 半色调过渡带：方点逐格放大直到相接成实面（零分隔线、零阴影、零模糊渐变）
        if dot.halftone_coverage > 0.01 {
            let slab_alpha = (dot.halftone_coverage as f32 * 1.35).clamp(0.0, 1.0);
            let rect = square_bounds_centered(origin, dot.position, dot.render_size_px);
            window.paint_quad(fill(rect, colors.slab.alpha(slab_alpha)));
        }
    }

    // 2. 操作态完全凝结后，用整块 176px 固定宽度实面保证仪表底板零子像素缝隙
    if morph_m >= 0.99 {
        let slab_w = OPERATIONAL_SLAB_WIDTH_PX.min(f64::from(bounds.size.width)) as f32;
        let slab_rect = Bounds::new(origin, size(px(slab_w), bounds.size.height));
        window.paint_quad(fill(slab_rect, colors.slab));
    }
}

/// 按前后深度（`front_half == false` 为核心后方，`true` 为核心前方）绘制三环、刻度与 II 环粒子带。
fn paint_rings_half(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    palette: &OrreryPalette,
    front_half: bool,
    window: &mut Window,
) {
    let ring_back = rgba_to_hsla(palette.ring_back);
    let ring_mid = rgba_to_hsla(palette.ring_mid);
    let ring_front = rgba_to_hsla(palette.ring_front);
    let ring_spec = rgba_to_hsla(palette.ring_spec);

    for ring in &frame.rings {
        if ring.draw_progress <= 1e-3 {
            continue;
        }
        if ring.has_stroke {
            paint_stroked_ring_half(
                origin,
                frame.center,
                ring,
                front_half,
                ring_back,
                ring_mid,
                ring_front,
                window,
            );
        } else {
            // II 环不画线：仅绘制按黄金角排布的锐利方点粒子带
            paint_ring_ii_particles_half(
                origin, ring, front_half, ring_back, ring_mid, ring_front, window,
            );
        }

        // 刻度与纪元刻度
        let max_angle = ring.draw_progress * TAU;
        for tick in &ring.ticks {
            let is_front = tick.depth >= 0.0;
            if is_front != front_half {
                continue;
            }
            let rel_angle = (tick.longitude_rad - ring.epoch_longitude_rad).rem_euclid(TAU);
            if rel_angle > max_angle + 1e-4 {
                continue;
            }
            let stroke_w = if tick.is_epoch { px(1.5) } else { px(1.0) };
            let depth_factor = (0.38 + 0.62 * (0.5 + 0.5 * tick.depth)) as f32;
            let base = if tick.is_epoch { ring_spec } else { ring_front };
            let color = base.alpha((base.a * depth_factor).clamp(0.04, 0.95));

            let mut builder = PathBuilder::stroke(stroke_w);
            builder.move_to(to_window_pt(origin, tick.inner_point));
            builder.line_to(to_window_pt(origin, tick.outer_point));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_stroked_ring_half(
    origin: Point<Pixels>,
    center: Vec2,
    ring: &RingSnapshot,
    front_half: bool,
    ring_back: Hsla,
    ring_mid: Hsla,
    ring_front: Hsla,
    window: &mut Window,
) {
    let total_steps = ((RING_ARC_SEGMENTS as f64) * ring.draw_progress)
        .ceil()
        .max(1.0) as usize;
    let d_theta = (ring.draw_progress * TAU) / (total_steps as f64);

    // 将弧段按深度分成 3 档色桶（back / mid / front），每档合批一次描边。
    let mut back_builder = PathBuilder::stroke(px(1.0));
    let mut mid_builder = PathBuilder::stroke(px(1.0));
    let mut front_builder = PathBuilder::stroke(px(1.0));
    let mut has_back = false;
    let mut has_mid = false;
    let mut has_front = false;

    for i in 0..total_steps {
        let a0 = ring.epoch_longitude_rad + (i as f64) * d_theta;
        let a1 = a0 + d_theta;
        let mid_a = 0.5 * (a0 + a1);
        let depth = mid_a.sin();
        if (depth >= 0.0) != front_half {
            continue;
        }
        let p0 = to_window_pt(
            origin,
            Vec2::new(
                center.x + ring.radius_x * a0.cos(),
                center.y + ring.radius_y * a0.sin(),
            ),
        );
        let p1 = to_window_pt(
            origin,
            Vec2::new(
                center.x + ring.radius_x * a1.cos(),
                center.y + ring.radius_y * a1.sin(),
            ),
        );
        if depth < -0.25 {
            back_builder.move_to(p0);
            back_builder.line_to(p1);
            has_back = true;
        } else if depth > 0.25 {
            front_builder.move_to(p0);
            front_builder.line_to(p1);
            has_front = true;
        } else {
            mid_builder.move_to(p0);
            mid_builder.line_to(p1);
            has_mid = true;
        }
    }

    if has_back && let Ok(path) = back_builder.build() {
        window.paint_path(path, ring_back);
    }
    if has_mid && let Ok(path) = mid_builder.build() {
        window.paint_path(path, ring_mid);
    }
    if has_front && let Ok(path) = front_builder.build() {
        window.paint_path(path, ring_front);
    }
}

fn paint_ring_ii_particles_half(
    origin: Point<Pixels>,
    ring: &RingSnapshot,
    front_half: bool,
    ring_back: Hsla,
    ring_mid: Hsla,
    ring_front: Hsla,
    window: &mut Window,
) {
    let max_angle = ring.draw_progress * TAU;
    for particle in &ring.particles {
        if (particle.depth >= 0.0) != front_half {
            continue;
        }
        let rel_angle = (particle.longitude_rad - ring.epoch_longitude_rad).rem_euclid(TAU);
        if rel_angle > max_angle + 1e-4 {
            continue;
        }
        let color = if particle.depth < -0.25 {
            ring_back
        } else if particle.depth > 0.25 {
            ring_front
        } else {
            ring_mid
        };
        let rect = square_bounds_centered(origin, particle.position, particle.size.as_px());
        window.paint_quad(fill(rect, color));
    }
}

/// Layer 3: 纪元刻度经度差 ≤ 3° 时沿该经线绘制核心对齐线。
fn paint_alignments(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    palette: &OrreryPalette,
    window: &mut Window,
) {
    if frame.alignments.is_empty() || frame.labels_opacity <= 0.01 {
        return;
    }
    let spec = rgba_to_hsla(palette.ring_spec);
    for alignment in &frame.alignments {
        let alpha =
            (spec.a * alignment.intensity as f32 * frame.labels_opacity as f32).clamp(0.0, 0.85);
        if alpha <= 0.01 {
            continue;
        }
        let mut builder = PathBuilder::stroke(px(1.0));
        builder.move_to(to_window_pt(origin, alignment.start));
        builder.line_to(to_window_pt(origin, alignment.end));
        if let Ok(path) = builder.build() {
            window.paint_path(path, spec.alpha(alpha));
        }
    }
}

/// Layer 4: 绘制 Agent → ZenPie 入口与 ZenPie 出口 → 模型池的水平三次贝塞尔导管。
fn paint_conduits(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    palette: &OrreryPalette,
    colors: &ColorTokens,
    window: &mut Window,
) {
    if frame.labels_opacity <= 0.01 {
        return;
    }
    let mid = rgba_to_hsla(palette.ring_mid);
    let front = rgba_to_hsla(palette.ring_front);

    for agent in &frame.agents {
        if agent.opacity <= 0.01 {
            continue;
        }
        let base = if agent.selected { front } else { mid };
        let alpha = (base.a * agent.opacity as f32 * frame.labels_opacity as f32).clamp(0.0, 0.65);
        stroke_cubic_bezier(
            origin,
            agent.conduit_curve,
            px(1.0),
            base.alpha(alpha),
            window,
        );
    }

    for pool in &frame.pools {
        if pool.opacity <= 0.01 {
            continue;
        }
        let base = match pool.status {
            NodeStatus::Warn => colors.warn.alpha(0.45),
            NodeStatus::Err => colors.err.alpha(0.45),
            NodeStatus::Live => colors.live.alpha(0.42),
            NodeStatus::Neutral => mid,
        };
        let alpha = (base.a * pool.opacity as f32 * frame.labels_opacity as f32).clamp(0.0, 0.65);
        stroke_cubic_bezier(
            origin,
            pool.conduit_curve,
            px(1.0),
            base.alpha(alpha),
            window,
        );
    }
}

fn stroke_cubic_bezier(
    origin: Point<Pixels>,
    curve: CubicBezier2D,
    width: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::stroke(width);
    builder.move_to(to_window_pt(origin, curve.p0));
    builder.cubic_bezier_to(
        to_window_pt(origin, curve.p3),
        to_window_pt(origin, curve.p1),
        to_window_pt(origin, curve.p2),
    );
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Layer 5: 绘制 ZenPie 品牌点云核心（纯方形点云，无圆盘底座、无徽章、无外环）。
fn paint_core_point_cloud(
    origin: Point<Pixels>,
    points: &[CorePointProjected],
    colors: &ColorTokens,
    window: &mut Window,
) {
    for pt in points {
        if pt.alpha <= 0.01 {
            continue;
        }
        let color = if pt.illumination > 0.05 {
            let t = pt.illumination.clamp(0.0, 1.0) as f32;
            let blended = colors.ink.blend(colors.live.alpha(t));
            blended.alpha((pt.alpha as f32).max(0.75 + 0.25 * t).clamp(0.0, 1.0))
        } else {
            colors.ink.alpha((pt.alpha as f32).clamp(0.0, 1.0))
        };
        let rect = square_bounds_centered(origin, pt.position, pt.size.as_px());
        window.paint_quad(fill(rect, color));
    }
}

/// Layer 7: 绘制在途连续请求光点与衰减拖尾（对象级状态色，锐利方点，零光晕）。
fn paint_routes(
    origin: Point<Pixels>,
    routes: &[ProjectedRoute],
    colors: &ColorTokens,
    scale_factor: f64,
    window: &mut Window,
) {
    for route in routes {
        let route_color = status_color(route.status, colors, colors.live);

        // 1. 拖尾轨迹（由新到旧逐段衰减透明度）
        if route.trail.len() >= 2 {
            let seg_count = route.trail.len() - 1;
            for ix in 0..seg_count {
                let p0 = route.trail[ix];
                let p1 = route.trail[ix + 1];
                if p0.distance(p1) < 0.2 {
                    continue;
                }
                let frac = 1.0 - (ix as f32) / (seg_count as f32);
                let seg_alpha = (0.78 * frac * frac).clamp(0.06, 0.85);
                let stroke_w = px(1.0 + 0.6 * frac);
                let mut builder = PathBuilder::stroke(stroke_w);
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, route_color.alpha(seg_alpha));
                }
            }
        }

        // 2. 光点头部（吸附整像素的锐利 3px 方点）
        let snapped = Vec2::new(
            snap_to_device_pixel(route.head_position.x, scale_factor),
            snap_to_device_pixel(route.head_position.y, scale_factor),
        );
        let head_rect = square_bounds_centered(origin, snapped, 3.0);
        window.paint_quad(fill(head_rect, route_color));
    }
}

/// Layer 8: 绘制 II / III 环黄金角工具星点与调用星芒（零径向光晕）。
#[allow(clippy::too_many_arguments)]
fn paint_tools(
    origin: Point<Pixels>,
    viewport_width: f64,
    tools: &[ProjectedTool],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    window: &mut Window,
    cx: &mut App,
) {
    let star_color = rgba_to_hsla(palette.star);
    let rest_front = rgba_to_hsla(palette.ring_front);
    let rest_back = rgba_to_hsla(palette.ring_mid);

    for tool in tools {
        if tool.opacity <= 0.01 {
            continue;
        }
        let is_hovered = matches!(hovered, Some(HitTarget::Tool(id)) if id == &tool.id);
        let op = tool.opacity as f32;

        // 调用星芒：8 向锐利星芒线（140ms 绽放，3s 衰减），绝不用模糊圆晕
        if tool.starburst_intensity > 0.01 {
            let s = tool.starburst_intensity;
            let cardinal_len = 3.5 + 7.5 * s;
            let diag_len = 2.0 + 4.5 * s;
            let ray_alpha = (0.95 * s as f32 * op).clamp(0.0, 1.0);

            let mut rays = PathBuilder::stroke(px(1.0));
            let c = tool.position;
            let dirs: [(f64, f64, f64); 8] = [
                (1.0, 0.0, cardinal_len),
                (-1.0, 0.0, cardinal_len),
                (0.0, 1.0, cardinal_len),
                (0.0, -1.0, cardinal_len),
                (FRAC_1_SQRT_2, FRAC_1_SQRT_2, diag_len),
                (-FRAC_1_SQRT_2, FRAC_1_SQRT_2, diag_len),
                (FRAC_1_SQRT_2, -FRAC_1_SQRT_2, diag_len),
                (-FRAC_1_SQRT_2, -FRAC_1_SQRT_2, diag_len),
            ];
            for (dx, dy, len) in dirs {
                rays.move_to(to_window_pt(origin, c));
                rays.line_to(to_window_pt(
                    origin,
                    Vec2::new(c.x + dx * len, c.y + dy * len),
                ));
            }
            if let Ok(path) = rays.build() {
                window.paint_path(path, star_color.alpha(ray_alpha));
            }

            let core_rect = square_bounds_centered(origin, c, 3.0);
            window.paint_quad(fill(core_rect, star_color.alpha(op)));
        } else {
            let base = if tool.depth >= 0.0 {
                rest_front
            } else {
                rest_back
            };
            let color = if is_hovered {
                tokens.colors.ink.alpha(op)
            } else {
                base.alpha((base.a * op * 1.25).clamp(0.05, 0.85))
            };
            let side = if is_hovered {
                3.0
            } else if tool.ring == RingId::RingII {
                2.0
            } else {
                1.5
            };
            let rect = square_bounds_centered(origin, tool.position, side);
            window.paint_quad(fill(rect, color));
        }

        // 仅在悬停或星芒高亮且处于展开态时展示工具名称，保持星图克制清晰
        if (is_hovered || (tool.starburst_intensity > 0.35 && frame.morph_m < 0.5))
            && frame.labels_opacity > 0.05
        {
            let text_alpha = if is_hovered {
                op * frame.labels_opacity as f32
            } else {
                (tool.starburst_intensity as f32 * op * frame.labels_opacity as f32).clamp(0.0, 1.0)
            };
            let label_color = if tool.starburst_intensity > 0.2 {
                star_color.alpha(text_alpha)
            } else {
                tokens.colors.ink_2.alpha(text_alpha)
            };
            let text_x = tool.position.x + 8.0;
            let text_y = tool.position.y - 7.0;
            let right_limit = if text_y < 46.0 {
                viewport_width - 104.0
            } else {
                viewport_width - 24.0
            };
            let max_w = (right_limit - text_x).max(24.0);
            paint_canvas_text_truncated(
                origin,
                Vec2::new(text_x, text_y),
                &tool.label,
                max_w,
                fonts.sans.clone(),
                tokens.typography.label.size_px,
                tokens.typography.label.weight,
                label_color,
                TextAlign::Left,
                window,
                cx,
            );
        }
    }
}

/// Layer 9: 绘制 I 环模型密钥池（受光面朝向核心的相位球体 + 绕池 Key 卫星 + `可用/总数` 读数）。
#[allow(clippy::too_many_arguments)]
fn paint_pools(
    origin: Point<Pixels>,
    viewport_width: f64,
    pools: &[ProjectedPool],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    mode: ThemeMode,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let orbit_color = rgba_to_hsla(palette.ring_back);
    let radius = 7.5 - 1.5 * frame.morph_m;

    for pool in pools {
        if pool.opacity <= 0.01 {
            continue;
        }
        let op = pool.opacity as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Pool(id)) if id == &pool.id);

        // 1. 卫星轨道淡细椭圆（展开态且有启用卫星时）
        if frame.morph_m < 0.6 && !pool.satellites.is_empty() {
            let orbit_alpha =
                ((1.0 - frame.morph_m / 0.6) as f32 * orbit_color.a * op).clamp(0.0, 0.35);
            if orbit_alpha > 0.01 {
                stroke_ellipse(
                    to_window_pt(origin, pool.position),
                    13.5,
                    13.5 * 0.58,
                    px(0.75),
                    orbit_color.alpha(orbit_alpha),
                    window,
                );
            }
        }

        // 2. 相位受光球体（受光面严格朝向 ZenPie 核心，零光晕/零模糊）
        paint_phase_sphere(
            to_window_pt(origin, pool.position),
            radius,
            pool.light_dir_to_core,
            pool.status,
            is_hovered,
            op,
            mode,
            c,
            window,
        );

        // 3. 绕池公转的 API Key 卫星（停用 Key 已被仿真层排除，仅可用为中性色、限流 429 为 warn）
        for sat in &pool.satellites {
            let sat_color = match sat.status {
                NodeStatus::Warn => c.warn,
                NodeStatus::Err => c.err,
                NodeStatus::Live => c.live,
                NodeStatus::Neutral => c.ink_2,
            };
            let sat_side = if sat.status == NodeStatus::Warn {
                3.0
            } else {
                2.5
            };
            let rect = square_bounds_centered(origin, sat.position, sat_side);
            window.paint_quad(fill(rect, sat_color.alpha(op)));
        }

        // 4. 密钥池名称与 `可用/总数` 读数（不漂移，位于行星右侧）
        if frame.labels_opacity > 0.05 {
            let label_alpha = (op * frame.labels_opacity as f32).clamp(0.0, 1.0);
            let title_color = match pool.status {
                NodeStatus::Warn => c.warn.alpha(label_alpha),
                NodeStatus::Err => c.err.alpha(label_alpha),
                NodeStatus::Live => c.live.alpha(label_alpha),
                NodeStatus::Neutral => {
                    if is_hovered {
                        c.ink.alpha(label_alpha)
                    } else {
                        c.ink_2.alpha(label_alpha)
                    }
                }
            };
            let count_color = match pool.status {
                NodeStatus::Warn => c.warn.alpha(label_alpha),
                NodeStatus::Err => c.err.alpha(label_alpha),
                _ => c.ink_3.alpha(label_alpha),
            };

            let text_x = pool.position.x + radius + 10.0;
            let text_y = pool.position.y - 7.5;
            // 右上角姿态切换按钮占位 top=12..36, right=24, width≈72；纵向重叠时止步于其左缘，否则对齐 24px 右边距
            let right_limit = if text_y < 35.0 {
                viewport_width - 104.0
            } else {
                viewport_width - 24.0
            };

            let count_text = format!("{}/{}", pool.available_keys, pool.total_keys);
            let shaped_count = shape_canvas_text(
                &count_text,
                fonts.mono.clone(),
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                count_color,
                window,
            );
            let count_w = f64::from(shaped_count.width());
            let max_name_w = (right_limit - text_x - count_w - 6.0).max(20.0);

            let name_w = paint_canvas_text_truncated(
                origin,
                Vec2::new(text_x, text_y),
                &pool.label,
                max_name_w,
                fonts.sans.clone(),
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                title_color,
                TextAlign::Left,
                window,
                cx,
            );

            let line_h = px((tokens.typography.label.size_px * 1.4).round());
            let _ = shaped_count.paint(
                to_window_pt(origin, Vec2::new(text_x + name_w + 6.0, text_y)),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_phase_sphere(
    center: Point<Pixels>,
    radius: f64,
    light_dir: Vec2,
    status: NodeStatus,
    is_hovered: bool,
    opacity: f32,
    mode: ThemeMode,
    colors: &ColorTokens,
    window: &mut Window,
) {
    let (shadow_fill, lit_fill, stroke_color) = match status {
        NodeStatus::Warn => (
            colors.warn.alpha(0.28 * opacity),
            colors.warn.alpha(opacity),
            colors.warn.alpha(opacity),
        ),
        NodeStatus::Err => (
            colors.err.alpha(0.28 * opacity),
            colors.err.alpha(opacity),
            colors.err.alpha(opacity),
        ),
        NodeStatus::Live => (
            colors.live.alpha(0.26 * opacity),
            colors.live.alpha(opacity),
            colors.live.alpha(opacity),
        ),
        NodeStatus::Neutral => match mode {
            // 浅色墨面纸底：背光面为深墨色，朝向核心的受光面为明净实面
            ThemeMode::Light => (
                colors.ink_2.alpha(0.85 * opacity),
                colors.slab.alpha(opacity),
                colors
                    .ink
                    .alpha((if is_hovered { 1.0 } else { 0.88 }) * opacity),
            ),
            // 深色宇宙底：背光面为暗面，朝向核心的受光面为亮墨色
            ThemeMode::Dark => (
                colors.slab.alpha(opacity),
                colors.ink.alpha(0.92 * opacity),
                colors
                    .ink_2
                    .alpha((if is_hovered { 1.0 } else { 0.85 }) * opacity),
            ),
        },
    };

    // 1. 球体暗面整圆
    if let Some(base_circle) = build_filled_ellipse(center, radius, radius) {
        window.paint_path(base_circle, shadow_fill);
    }

    // 2. 朝向核心的受光相位半球（外半圆 + 晨昏线椭圆弧，约 60% 凸月受光相位）
    let dir = light_dir.normalized_or(Vec2::new(-1.0, 0.0));
    let perp = Vec2::new(-dir.y, dir.x);
    let cx = f64::from(center.x);
    let cy = f64::from(center.y);

    let mut phase = PathBuilder::fill();
    let outer_steps = 20usize;
    for i in 0..=outer_steps {
        let a = -0.5 * PI + PI * (i as f64) / (outer_steps as f64);
        let px_v = cx + radius * (a.cos() * dir.x + a.sin() * perp.x);
        let py_v = cy + radius * (a.cos() * dir.y + a.sin() * perp.y);
        let p = point(px(px_v as f32), px(py_v as f32));
        if i == 0 {
            phase.move_to(p);
        } else {
            phase.line_to(p);
        }
    }
    let terminator_steps = 12usize;
    let terminator_bulge = -0.24 * radius;
    for i in 1..terminator_steps {
        let a = 0.5 * PI - PI * (i as f64) / (terminator_steps as f64);
        let px_v = cx + terminator_bulge * a.cos() * dir.x + radius * a.sin() * perp.x;
        let py_v = cy + terminator_bulge * a.cos() * dir.y + radius * a.sin() * perp.y;
        phase.line_to(point(px(px_v as f32), px(py_v as f32)));
    }
    phase.close();
    if let Ok(path) = phase.build() {
        window.paint_path(path, lit_fill);
    }

    // 3. 1px 清晰轮廓（悬停时略微加重至 1.5px）
    let stroke_w = if is_hovered { px(1.5) } else { px(1.0) };
    stroke_ellipse(center, radius, radius, stroke_w, stroke_color, window);
}

fn stroke_ellipse(
    center: Point<Pixels>,
    rx: f64,
    ry: f64,
    width: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    if rx <= 0.25 || ry <= 0.25 {
        return;
    }
    let cx = f64::from(center.x);
    let cy = f64::from(center.y);
    let kx = rx * ELLIPSE_KAPPA;
    let ky = ry * ELLIPSE_KAPPA;
    let pt = |x: f64, y: f64| point(px(x as f32), px(y as f32));

    let mut builder = PathBuilder::stroke(width);
    builder.move_to(pt(cx + rx, cy));
    builder.cubic_bezier_to(pt(cx, cy - ry), pt(cx + rx, cy - ky), pt(cx + kx, cy - ry));
    builder.cubic_bezier_to(pt(cx - rx, cy), pt(cx - kx, cy - ry), pt(cx - rx, cy - ky));
    builder.cubic_bezier_to(pt(cx, cy + ry), pt(cx - rx, cy + ky), pt(cx - kx, cy + ry));
    builder.cubic_bezier_to(pt(cx + rx, cy), pt(cx + kx, cy + ry), pt(cx + rx, cy + ky));
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Layer 10: 绘制西侧子午弧上的 Agent 方形像素（选中实心、未选中空心）与不漂移标签。
#[allow(clippy::too_many_arguments)]
fn paint_agents(
    origin: Point<Pixels>,
    agents: &[ProjectedAgent],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let sq_side = 7.0 - 1.0 * frame.morph_m;

    for agent in agents {
        if agent.opacity <= 0.01 {
            continue;
        }
        let op = agent.opacity as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Agent(id)) if id == &agent.id);
        let rect = square_bounds_centered(origin, agent.position, sq_side);

        // 选中时实心 `ink`，未选中时空心 1px 方框（Square Pixel Rule：0px 圆角）
        if agent.selected {
            window.paint_quad(fill(rect, c.ink.alpha(op)));
        } else {
            let border = if is_hovered { c.ink } else { c.ink_2 };
            window.paint_quad(outline(rect, border.alpha(op), BorderStyle::Solid));
        }

        // 悬停外框反馈（1px 锐利方框，无圆角无光晕）
        if is_hovered {
            let outer = square_bounds_centered(origin, agent.position, sq_side + 4.0);
            window.paint_quad(outline(outer, c.line_strong.alpha(op), BorderStyle::Solid));
        }

        // Agent 名称标签（11px 底线，不压入左侧 176px 实面底板）
        if frame.labels_opacity > 0.05 {
            let label_alpha = (op * frame.labels_opacity as f32).clamp(0.0, 1.0);
            let label_color = if agent.selected || is_hovered {
                c.ink.alpha(label_alpha)
            } else {
                c.ink_2.alpha(label_alpha)
            };
            let weight = if agent.selected {
                FontWeight::MEDIUM
            } else {
                tokens.typography.label.weight
            };

            // 所有 Agent 标签统一排在方点左侧并按可用宽度截断，既不侵入 176px 仪表实面，
            // 也绝不翻转到右侧横穿 ZenPie 核心点云（保证短名与长名同侧右对齐）
            let min_safe_x = OPERATIONAL_SLAB_WIDTH_PX + 12.0;
            let max_label_w = (agent.position.x - 10.0 - min_safe_x).max(24.0);
            let shaped = shape_canvas_text_truncated(
                &agent.label,
                max_label_w,
                fonts.sans.clone(),
                tokens.typography.label.size_px,
                weight,
                label_color,
                window,
            );
            let text_w = f64::from(shaped.width());
            let text_x = (agent.position.x - 10.0 - text_w).max(min_safe_x);
            let text_y = agent.position.y - 7.5;
            let line_h = px((tokens.typography.label.size_px * 1.4).round());
            let _ = shaped.paint(
                to_window_pt(origin, Vec2::new(text_x, text_y)),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// Layer 11: 绘制左侧仪表区（唯一 Geist Pixel Square TPS 主读数 + VernierSpring 游标刻度尺 + 展开态真实调用记录）。
fn paint_tps_gauge(
    bounds: Bounds<Pixels>,
    gauge: &GaugeSnapshot,
    scale_factor: f64,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let origin = bounds.origin;
    let m = gauge.morph_m.clamp(0.0, 1.0);

    // 水平统一对齐到页面 24px（xl）边距；展开态 32px，操作态 24px（在 86px 底板内垂直居中）
    let left_x = 24.0_f64;
    let readout_top_y = 24.0 + (22.0 - 24.0) * m;
    let readout_font_px = tokens.typography.readout_hero.size_px
        + (tokens.typography.readout.size_px - tokens.typography.readout_hero.size_px) * m as f32;

    let readout_color = if gauge.tip_is_live { c.ink } else { c.ink_2 };
    let readout_line = shape_canvas_text(
        &gauge.formatted_tps,
        fonts.readout.clone(),
        readout_font_px,
        FontWeight::NORMAL,
        readout_color,
        window,
    );
    let readout_w = f64::from(readout_line.width());
    let readout_h = px(readout_font_px);
    let _ = readout_line.paint(
        to_window_pt(origin, Vec2::new(left_x, readout_top_y)),
        readout_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );

    // `TPS` 单位标签（11px，紧随主读数右侧基线对齐）
    let unit_y = readout_top_y + f64::from(readout_font_px)
        - f64::from(tokens.typography.label.size_px)
        - 2.0;
    paint_canvas_text(
        origin,
        Vec2::new(left_x + readout_w + 6.0, unit_y),
        "TPS",
        fonts.sans.clone(),
        tokens.typography.label.size_px,
        tokens.typography.label.weight,
        c.ink_3,
        TextAlign::Left,
        window,
        cx,
    );

    // 游标刻度尺（1.5px 宽、2.5px 间距、4px 普通 / 7px 主刻度 / 8px live 尖端，0px 圆角）
    let vernier_bottom_y = readout_top_y + f64::from(readout_font_px) + 12.0 + 8.0 - 2.0 * m;
    paint_vernier_scale(
        origin,
        left_x,
        vernier_bottom_y,
        gauge.vernier_ratio,
        gauge.tip_is_live,
        scale_factor,
        c,
        window,
    );

    // 展开态左下角：仅在存在真实调用记录时显示最近 3 条摘要（Real Event Rule）
    if !gauge.recent_calls.is_empty() && m < 0.65 && gauge.labels_opacity > 0.05 {
        let fade = ((1.0 - m / 0.65) * gauge.labels_opacity).clamp(0.0, 1.0) as f32;
        let hero_h = f64::from(bounds.size.height);
        let row_h = 18.0;
        let count = gauge.recent_calls.len();
        let start_y = (hero_h - 18.0 - (count as f64) * row_h).max(vernier_bottom_y + 20.0);

        for (ix, rec) in gauge.recent_calls.iter().enumerate() {
            let y = start_y + (ix as f64) * row_h;
            let dot_color = status_color(rec.status, c, c.ink_3).alpha(fade);
            let dot_rect = square_bounds_centered(origin, Vec2::new(left_x + 2.0, y + 7.5), 4.0);
            window.paint_quad(fill(dot_rect, dot_color));

            let line = format!(
                "{} -> {}  {}ms",
                rec.agent_label, rec.pool_label, rec.latency_ms
            );
            paint_canvas_text(
                origin,
                Vec2::new(left_x + 10.0, y),
                &line,
                fonts.mono.clone(),
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                c.ink_3.alpha(fade),
                TextAlign::Left,
                window,
                cx,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_vernier_scale(
    origin: Point<Pixels>,
    left_x: f64,
    bottom_y: f64,
    ratio: f64,
    tip_is_live: bool,
    scale_factor: f64,
    colors: &ColorTokens,
    window: &mut Window,
) {
    let tick_w = f64::from(vernier_metrics::TICK_WIDTH_PX);
    let tick_gap = f64::from(vernier_metrics::TICK_GAP_PX);
    let minor_h = f64::from(vernier_metrics::MINOR_TICK_HEIGHT_PX);
    let major_h = f64::from(vernier_metrics::MAJOR_TICK_HEIGHT_PX);
    let tip_h = f64::from(vernier_metrics::TIP_HEIGHT_PX);
    let pitch = tick_w + tick_gap;

    let max_ix = VERNIER_TICK_COUNT.saturating_sub(1);
    let clamped_ratio = ratio.clamp(0.0, 1.0);
    let tip_ix = ((clamped_ratio * (max_ix as f64)).round() as usize).min(max_ix);
    let tip_color = if tip_is_live {
        colors.live
    } else {
        colors.ink_3
    };

    for ix in 0..VERNIER_TICK_COUNT {
        let is_tip = ix == tip_ix;
        let is_major = ix % VERNIER_MAJOR_EVERY == 0;
        let is_lit = ix <= tip_ix;

        let h = if is_tip {
            tip_h
        } else if is_major {
            major_h
        } else {
            minor_h
        };
        let color = if is_tip {
            tip_color
        } else if is_lit {
            colors.ink_2
        } else {
            colors.line_strong
        };

        let x = snap_to_device_pixel(left_x + (ix as f64) * pitch, scale_factor);
        let y = snap_to_device_pixel(bottom_y - h, scale_factor);
        let rect = Bounds::new(
            to_window_pt(origin, Vec2::new(x, y)),
            size(px(tick_w as f32), px(h as f32)),
        );
        window.paint_quad(fill(rect, color));
    }
}

fn shape_canvas_text(
    text: &str,
    family: SharedString,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    window: &Window,
) -> gpui_kit::ShapedLine {
    let mut f: Font = font(family);
    f.weight = weight;
    let run = TextRun {
        len: text.len(),
        font: f,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_owned()),
        px(font_size_px),
        &[run],
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn shape_canvas_text_truncated(
    text: &str,
    max_width: f64,
    family: SharedString,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    window: &Window,
) -> gpui_kit::ShapedLine {
    let full = shape_canvas_text(text, family.clone(), font_size_px, weight, color, window);
    if max_width <= 0.0 || f64::from(full.width()) <= max_width {
        return full;
    }

    let char_ends: Vec<usize> = text
        .char_indices()
        .map(|(ix, ch)| ix + ch.len_utf8())
        .collect();
    let mut lo = 0usize;
    let mut hi = char_ends.len();
    let mut best = shape_canvas_text("…", family.clone(), font_size_px, weight, color, window);

    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prefix = text[..char_ends[mid - 1]].trim_end();
        let candidate = format!("{prefix}…");
        let shaped = shape_canvas_text(
            &candidate,
            family.clone(),
            font_size_px,
            weight,
            color,
            window,
        );
        if f64::from(shaped.width()) <= max_width {
            best = shaped;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }

    best
}

#[allow(clippy::too_many_arguments)]
fn paint_canvas_text_truncated(
    origin: Point<Pixels>,
    pos: Vec2,
    text: &str,
    max_width: f64,
    family: SharedString,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let shaped =
        shape_canvas_text_truncated(text, max_width, family, font_size_px, weight, color, window);
    let w = f64::from(shaped.width());
    let line_h = px((font_size_px * 1.4).round());
    let _ = shaped.paint(to_window_pt(origin, pos), line_h, align, None, window, cx);
    w
}

#[allow(clippy::too_many_arguments)]
fn paint_canvas_text(
    origin: Point<Pixels>,
    pos: Vec2,
    text: &str,
    family: SharedString,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let shaped = shape_canvas_text(text, family, font_size_px, weight, color, window);
    let w = f64::from(shaped.width());
    let line_h = px((font_size_px * 1.4).round());
    let _ = shaped.paint(to_window_pt(origin, pos), line_h, align, None, window, cx);
    w
}

// ============================================================================
// 单元测试与 GPUI 无头渲染测试
// ============================================================================

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Bounds, MouseButton, WindowBounds, WindowOptions, point, px, size,
    };

    use super::*;
    use crate::orrery::{
        AgentTakeoverMode, HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX, OrreryAgentInput,
        OrreryKeyInput, OrreryPoolInput, OrrerySceneInput, OrreryToolInput, ToolKind,
    };
    use crate::theme::{apply_theme, register_fonts};

    fn sample_scene() -> OrrerySceneInput {
        OrrerySceneInput {
            agents: vec![
                OrreryAgentInput {
                    id: "claude".into(),
                    label: "Claude Code".into(),
                    takeover: AgentTakeoverMode::Managed,
                    selected: true,
                    pool_ids: vec!["zenmux".into(), "anthropic".into()],
                    enabled_tool_ids: vec!["mcp-search".into(), "skill-git".into()],
                },
                OrreryAgentInput {
                    id: "codex".into(),
                    label: "Codex".into(),
                    takeover: AgentTakeoverMode::Managed,
                    selected: false,
                    pool_ids: vec!["anthropic".into()],
                    enabled_tool_ids: vec!["cli-rg".into()],
                },
                OrreryAgentInput {
                    id: "zed".into(),
                    label: "Zed".into(),
                    takeover: AgentTakeoverMode::Unmanaged,
                    selected: false,
                    pool_ids: vec!["unused-pool".into()],
                    enabled_tool_ids: vec!["unused-tool".into()],
                },
            ],
            pools: vec![
                OrreryPoolInput {
                    id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: NodeStatus::Warn,
                    keys: vec![
                        OrreryKeyInput {
                            id: "zm-1".into(),
                            enabled: true,
                            status: NodeStatus::Warn,
                        },
                        OrreryKeyInput {
                            id: "zm-2".into(),
                            enabled: true,
                            status: NodeStatus::Neutral,
                        },
                        OrreryKeyInput {
                            id: "zm-off".into(),
                            enabled: false,
                            status: NodeStatus::Neutral,
                        },
                    ],
                },
                OrreryPoolInput {
                    id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: NodeStatus::Neutral,
                    keys: vec![OrreryKeyInput {
                        id: "ant-1".into(),
                        enabled: true,
                        status: NodeStatus::Neutral,
                    }],
                },
            ],
            tools: vec![
                OrreryToolInput {
                    id: "mcp-search".into(),
                    label: "Web Search".into(),
                    kind: ToolKind::WebSearch,
                },
                OrreryToolInput {
                    id: "skill-git".into(),
                    label: "Git".into(),
                    kind: ToolKind::Skill,
                },
                OrreryToolInput {
                    id: "cli-rg".into(),
                    label: "ripgrep".into(),
                    kind: ToolKind::Cli,
                },
            ],
        }
    }

    #[test]
    fn tps_readout_rolls_smoothly_and_settles_to_exact_value() {
        let mut spring = VernierSpring::new(142.0);
        assert_eq!(format_tps_readout(&spring), "142");

        spring.set_target(98.0, false);
        let mut saw_overshoot_dip = false;
        for _ in 0..80 {
            spring.step(1.0 / 120.0, false);
            if spring.display_value().round() as u64 == 94 {
                saw_overshoot_dip = true;
            }
        }
        assert!(
            saw_overshoot_dip,
            "142 -> 98 transition must dip through ~94 before settling"
        );
        assert!(spring.is_settled());
        assert_eq!(format_tps_readout(&spring), "98");

        // 小数值保留一位小数
        spring.set_target(4.6, true);
        assert!(spring.is_settled());
        assert_eq!(format_tps_readout(&spring), "4.6");

        // 零值整定为精确整数 "0"
        spring.set_target(0.0, true);
        assert_eq!(format_tps_readout(&spring), "0");
    }

    #[test]
    fn rgba_conversion_and_backdrop_interpolation_stay_in_bounds() {
        let light = OrreryPalette::light();
        let dark = OrreryPalette::dark();
        let mid_light = lerp_rgba(light.backdrop_center, light.backdrop_edge, 0.5);
        assert!(mid_light.r > light.backdrop_edge.r && mid_light.r < light.backdrop_center.r);

        let mid_dark = lerp_rgba(dark.backdrop_center, dark.backdrop_edge, 0.5);
        assert!(mid_dark.r > dark.backdrop_edge.r && mid_dark.r < dark.backdrop_center.r);

        let star = rgba_to_hsla(light.star);
        assert!(star.a > 0.99);
    }

    #[gpui_kit::test]
    fn renders_empty_and_active_scenes_across_poses_and_themes(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(false, cx);
            view.complete_startup(cx);
            view
        });

        // 1. 空场景（浅色展开态 344px）
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert_eq!(h.pose(), CameraPose::Expanded);
            assert!((h.hero_height() - HERO_HEIGHT_EXPANDED_PX).abs() < 1e-6);
            assert_eq!(h.formatted_tps(), "0");
            assert!(h.last_hit_regions().is_empty());
        });

        // 2. 激活场景 + 路由 + 真实调用记录 + 游标弹簧（浅色展开态）
        vcx.update(|window, cx| {
            hero.update(cx, |h, cx| {
                h.sync_scene(&sample_scene(), cx);
                h.set_tps(142.0, cx);
                h.set_recent_calls(
                    vec![OrreryCallRecord::new(
                        "req-1",
                        "Claude Code",
                        "ZenMux",
                        312,
                        NodeStatus::Warn,
                    )],
                    cx,
                );
                assert!(h.launch_route(
                    RouteRequest {
                        id: 1,
                        agent_id: "claude".into(),
                        pool_id: "zenmux".into(),
                        tool_id: Some("mcp-search".into()),
                        status: NodeStatus::Warn,
                    },
                    cx,
                ));
                h.tick(0.35, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert_eq!(h.active_route_count(), 1);
            assert!(!h.last_hit_regions().is_empty());
        });

        // 3. 切换操作态（收起 360ms -> 86px）并验证深色主题渲染 + TPS 指针不受姿态切换影响
        vcx.update(|window, cx| {
            hero.update(cx, |h, cx| {
                // 先让 TPS 指针彻底整定
                h.tick(0.65, 1200.0, cx);
                assert!(h.tps_is_settled());
                h.set_pose(CameraPose::Operational, cx);
                // 姿态切换不得惊动 TPS 游标指针
                assert!(h.tps_is_settled());
                h.tick(0.40, 1200.0, cx);
            });
            apply_theme(ThemeMode::Dark, cx);
            window.draw(cx).clear(cx);

            let h = hero.read(cx);
            assert_eq!(h.pose(), CameraPose::Operational);
            assert!((h.morph_m() - 1.0).abs() < 1e-6);
            assert!((h.hero_height() - HERO_HEIGHT_OPERATIONAL_PX).abs() < 1e-6);
            assert_eq!(h.formatted_tps(), "142");
        });

        // 4. 展开态（深色主题，440ms）
        vcx.update(|window, cx| {
            hero.update(cx, |h, cx| {
                h.set_pose(CameraPose::Expanded, cx);
                h.tick(0.45, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert_eq!(h.pose(), CameraPose::Expanded);
            assert!((h.hero_height() - HERO_HEIGHT_EXPANDED_PX).abs() < 1e-6);
        });
    }

    #[gpui_kit::test]
    fn reduced_motion_snaps_immediately_and_schedules_zero_frames(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(true, cx);
            view.sync_scene(&sample_scene(), cx);
            view.set_tps(88.0, cx);
            view
        });

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            // reduced_motion 静态下不得安排下一帧回调（零空转 CPU）
            assert_eq!(window.simulate_next_frame(cx), 0);

            let h = hero.read(cx);
            assert!(h.is_reduced_motion());
            assert!(!h.is_animating());
            assert!(h.tps_is_settled());
            assert_eq!(h.formatted_tps(), "88");
            assert_eq!(h.hero_height(), HERO_HEIGHT_EXPANDED_PX);

            // 姿态切换与 TPS 变更均立即完成，不排帧
            hero.update(cx, |h, cx| {
                h.set_pose(CameraPose::Operational, cx);
                h.set_tps(64.0, cx);
                assert!(!h.launch_route(
                    RouteRequest {
                        id: 7,
                        agent_id: "claude".into(),
                        pool_id: "anthropic".into(),
                        tool_id: None,
                        status: NodeStatus::Live,
                    },
                    cx,
                ));
            });
            window.draw(cx).clear(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);

            let h = hero.read(cx);
            assert_eq!(h.pose(), CameraPose::Operational);
            assert_eq!(h.hero_height(), HERO_HEIGHT_OPERATIONAL_PX);
            assert_eq!(h.formatted_tps(), "64");
            assert_eq!(h.active_route_count(), 0);
        });
    }

    #[gpui_kit::test]
    async fn clicking_pool_agent_and_pose_toggle_fires_callbacks(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestEventExt as _;
        use gpui_kit::test::TestWindowExt as _;

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let clicked_pool: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let clicked_agent: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let last_pose: Rc<RefCell<Option<CameraPose>>> = Rc::new(RefCell::new(None));

        let pool_cb_slot = clicked_pool.clone();
        let agent_cb_slot = clicked_agent.clone();
        let pose_cb_slot = last_pose.clone();

        let (handle, hero) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1200.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| {
                        cx.new(|cx| {
                            let mut view = OrreryHeroView::with_reduced_motion(true, cx)
                                .on_pool_click(move |id, _, _| {
                                    *pool_cb_slot.borrow_mut() = Some(id.to_owned());
                                })
                                .on_agent_click(move |id, _, _| {
                                    *agent_cb_slot.borrow_mut() = Some(id.to_owned());
                                })
                                .on_pose_change(move |pose, _, _| {
                                    *pose_cb_slot.borrow_mut() = Some(pose);
                                });
                            view.sync_scene(&sample_scene(), cx);
                            view
                        })
                    },
                )
            })
            .await
            .expect("open headless orrery test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            let (origin, regions) = {
                let h = hero.read(cx);
                let origin = h.shared.borrow().last_bounds.origin;
                (origin, h.last_hit_regions())
            };

            let pool_region = regions
                .iter()
                .find(|r| matches!(&r.target, HitTarget::Pool(id) if id == "zenmux"))
                .expect("zenmux pool hit region exists");
            let pool_pt = point(
                origin.x + px(pool_region.center.x as f32),
                origin.y + px(pool_region.center.y as f32),
            );
            window.pointer_down(pool_pt, MouseButton::Left, cx);
            window.pointer_up(pool_pt, MouseButton::Left, cx);
            assert_eq!(clicked_pool.borrow().as_deref(), Some("zenmux"));

            let agent_region = regions
                .iter()
                .find(|r| matches!(&r.target, HitTarget::Agent(id) if id == "claude"))
                .expect("claude agent hit region exists");
            let agent_pt = point(
                origin.x + px(agent_region.center.x as f32),
                origin.y + px(agent_region.center.y as f32),
            );
            window.pointer_down(agent_pt, MouseButton::Left, cx);
            window.pointer_up(agent_pt, MouseButton::Left, cx);
            assert_eq!(clicked_agent.borrow().as_deref(), Some("claude"));

            // 悬停命中更新 hovered_target
            window.pointer_move(pool_pt, None, cx);
            assert_eq!(
                hero.read(cx).hovered_target(),
                Some(&HitTarget::Pool("zenmux".into()))
            );

            // 通过固定位置姿态按钮切换至操作态并确认按钮位置不漂移、Hero 高度同步变化
            let hero_h_before = f64::from(window.find("orrery-hero").bounds().size.height);
            assert!((hero_h_before - HERO_HEIGHT_EXPANDED_PX).abs() < 0.5);

            let toggle_pos_before = window.find("orrery-pose-toggle-slot").bounds().origin;
            window.click("orrery-pose-toggle-slot", cx);
            assert_eq!(*last_pose.borrow(), Some(CameraPose::Operational));
            assert_eq!(hero.read(cx).pose(), CameraPose::Operational);

            let toggle_pos_after = window.find("orrery-pose-toggle-slot").bounds().origin;
            assert_eq!(
                toggle_pos_before, toggle_pos_after,
                "pose toggle button must stay at a fixed position across poses"
            );
            let hero_h_after = f64::from(window.find("orrery-hero").bounds().size.height);
            assert!((hero_h_after - HERO_HEIGHT_OPERATIONAL_PX).abs() < 0.5);
        })
        .expect("run headless interaction assertions");
    }

    #[gpui_kit::test]
    fn active_animation_schedules_frames_and_preview_tps_restores_cleanly(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(false, cx);
            view.complete_startup(cx);
            view.sync_scene(&sample_scene(), cx);
            view.set_tps(120.0, cx);
            view
        });

        vcx.update(|window, cx| {
            // 正常模式下应安排下一帧动画，且不重复排帧
            window.draw(cx).clear(cx);
            assert!(hero.read(cx).is_animating());
            assert_eq!(window.simulate_next_frame(cx), 1);

            // 预览 TPS 临时切换与恢复，并推进到工具路由到达以覆盖星芒渲染
            hero.update(cx, |h, cx| {
                h.set_preview_tps(Some(54.0), cx);
                assert_eq!(h.tps_target(), 54.0);
                h.tick(0.65, 1200.0, cx);
                assert_eq!(h.formatted_tps(), "54");

                h.set_preview_tps(None, cx);
                assert_eq!(h.tps_target(), 120.0);
                h.tick(0.65, 1200.0, cx);
                assert_eq!(h.formatted_tps(), "120");

                assert!(h.launch_route(
                    RouteRequest {
                        id: 9,
                        agent_id: "claude".into(),
                        pool_id: "anthropic".into(),
                        tool_id: Some("mcp-search".into()),
                        status: NodeStatus::Live,
                    },
                    cx,
                ));
                // 推进至工具路由抵达瞬间 + 星芒绽放峰值（3.4s + 0.14s）
                h.tick(3.54, 1200.0, cx);
            });
            window.draw(cx).clear(cx);

            // 运行期切入 reduced_motion：立即停止后续排帧
            hero.update(cx, |h, cx| {
                h.set_reduced_motion(Some(true), cx);
            });
            window.draw(cx).clear(cx);
            assert!(!hero.read(cx).is_animating());
            // 先前遗留帧清空后再次渲染应为 0
            let _ = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        });
    }
}
