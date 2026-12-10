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
use std::collections::HashMap;
use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::{
    App, BorderStyle, Bounds, BoxShadow, Context, EventEmitter, Font, FontWeight, Hitbox,
    HitboxBehavior, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, PathBuilder, Pixels, Point, Render, Rgba, ShapedLine,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, TextAlign, TextRun,
    Window, canvas, div, fill, font, outline, point, px, size,
};

use crate::orrery::{
    CameraPose, CubicBezier2D, HitRegion, HitTarget, MatrixDot, NodeStatus,
    OPERATIONAL_SLAB_WIDTH_PX, OrreryFrame, OrreryPalette, OrrerySimulation, ProjectedAgent,
    ProjectedPool, ProjectedRoute, ProjectedTool, RgbaColor, RingId, RingSnapshot, RouteRequest,
    Vec2, VernierSpring, ring_point_3d, snap_to_device_pixel, vernier_metrics,
};
use crate::theme::{FontFamilies, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ColorTokens, DesignTokens, ThemeMode, px_to_rems};

/// 默认游标刻度尺上限（TPS）。实际读数超过此值时自动温和扩容，保证指针不过界裁切。
const DEFAULT_TPS_SCALE_MAX: f64 = 200.0;

/// 游标刻度尺总刻度数（24 格，每 6 格一主刻度，总宽 93.5px 稳妥落入 176px 实面内）。
const VERNIER_TICK_COUNT: usize = 24;

/// 游标刻度尺主刻度间隔（每 6 格一主刻度）。
const VERNIER_MAJOR_EVERY: usize = 6;

/// 展开态底部最多展示的真实调用记录条数。
const MAX_RECENT_CALLS_DISPLAY: usize = 3;

/// 单帧时间增量安全上限（秒），避免系统休眠恢复时产生巨幅跳变。
const MAX_FRAME_DT_SECS: f64 = 0.10;

/// 椭圆背景视场分级层数（36 层纯色同心椭圆带，消除深色模式椭圆形色带，零模糊/零光晕）。
const BACKDROP_ELLIPSE_BANDS: usize = 36;

/// 环弧几何分段数量（180 段平滑三维椭圆弧 + 连续景深透明度）。
const RING_ARC_SEGMENTS: usize = 180;

/// 单半球环弧透明度分级桶数（18 档连续渐变，单档步进 < 0.02 alpha，零跳变且高帧率合批）。
const RING_DEPTH_BUCKETS: usize = 18;

/// 三次贝塞尔曲线拟合四分之一圆/椭圆的经典控制点系数 `4/3 * (√2 - 1)`。
const ELLIPSE_KAPPA: f64 = 0.552_284_749_830_793_6;

/// 画布排版文字缓存上限（防止极端动态文本无限增长）。
const MAX_TEXT_CACHE_ENTRIES: usize = 256;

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
    /// 命中的模型或工具名称。
    pub pool_label: SharedString,
    /// 真实耗时（毫秒）。
    pub latency_ms: u64,
    /// 对象级状态色语义。
    pub status: NodeStatus,
    /// 可选真实触发时间戳（`HH:MM:SS` 格式，缺省时显示 `—`）。
    pub timestamp: Option<SharedString>,
    /// 是否为工具星点调用（为 `true` 时目标列以 `live` 色标出）。
    pub is_tool: bool,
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
            timestamp: None,
            is_tool: false,
        }
    }

    /// 附加真实触发时间戳（如 `"13:02:15"`）。
    #[must_use]
    pub fn with_timestamp(mut self, timestamp: impl Into<SharedString>) -> Self {
        self.timestamp = Some(timestamp.into());
        self
    }

    /// 标记是否为外环工具调用。
    #[must_use]
    pub fn with_is_tool(mut self, is_tool: bool) -> Self {
        self.is_tool = is_tool;
        self
    }
}

/// 画布排版文字缓存键（避免 60–120Hz 逐帧重复二分 `shape_line`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextCacheKey {
    text: String,
    max_width_px: i32,
    family_tag: u8,
    font_size_tenths: i32,
    weight_num: u16,
    color_rgba_bits: u32,
    scale_hundredths: i32,
}

/// 在 `prepaint` / `paint` 与鼠标命中之间共享的轻量帧缓存（复用点阵缓冲区与排版文字缓存）。
struct CanvasSharedState {
    dot_buffer: Vec<MatrixDot>,
    text_cache: HashMap<TextCacheKey, ShapedLine>,
    last_bounds: Bounds<Pixels>,
    last_hit_regions: Vec<HitRegion>,
    last_viewport_width: f64,
}

impl Default for CanvasSharedState {
    fn default() -> Self {
        Self {
            dot_buffer: Vec::with_capacity(4096),
            text_cache: HashMap::with_capacity(64),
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
    is_degraded: bool,
    ttft_ms: Option<u64>,
    key_counts: Option<(usize, usize)>,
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
    ttft_ms: Option<u64>,
    key_counts: Option<(usize, usize)>,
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
            ttft_ms: None,
            key_counts: None,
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
        self.simulation.set_agent_status(agent_id, status);
        cx.notify();
    }

    /// 批量替换 Agent 在天体仪上的对象级状态色映射。
    pub fn set_agent_statuses(
        &mut self,
        statuses: HashMap<String, NodeStatus>,
        cx: &mut Context<Self>,
    ) {
        self.simulation.set_agent_statuses(statuses);
        cx.notify();
    }

    /// 读取当前显式设置的首字延迟（ms）。
    #[must_use]
    pub fn ttft_ms(&self) -> Option<u64> {
        self.ttft_ms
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
            HitTarget::Core => {
                self.toggle_pose(window, cx);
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
                        let is_degraded = prepaint
                            .frame
                            .pools
                            .iter()
                            .any(|p| matches!(p.status, NodeStatus::Warn | NodeStatus::Err));
                        let derived_keys = if prepaint.frame.pools.is_empty() {
                            None
                        } else {
                            let avail: usize =
                                prepaint.frame.pools.iter().map(|p| p.available_keys).sum();
                            let total: usize =
                                prepaint.frame.pools.iter().map(|p| p.total_keys).sum();
                            (total > 0).then_some((avail, total))
                        };
                        let ttft_ms = view
                            .ttft_ms
                            .or_else(|| view.recent_calls.first().map(|r| r.latency_ms));
                        GaugeSnapshot {
                            formatted_tps: format_tps_readout(&view.tps_spring),
                            vernier_ratio: view.tps_spring.normalized_ratio(
                                0.0,
                                effective_max,
                                false,
                            ),
                            tip_is_live,
                            is_degraded,
                            ttft_ms,
                            key_counts: view.key_counts.or(derived_keys),
                            morph_m: prepaint.frame.morph_m,
                            labels_opacity: prepaint.frame.labels_opacity,
                            recent_calls: view.recent_calls.clone(),
                            hovered_target: view.hovered_target.clone(),
                        }
                    };

                    // 1. 椭圆视场底色（36 层纯色平滑椭圆带，零光晕/零模糊/零深色条带）
                    paint_void_backdrop(bounds, &palette, window);

                    // 2. 10px 测量点阵 + 零切缝半色调过渡带（100% 不透明 slab 方格 10px -> 0px）
                    {
                        let state = shared_paint.borrow();
                        paint_dot_matrix_and_halftone(
                            bounds,
                            &state.dot_buffer,
                            prepaint.frame.plate_x,
                            &palette,
                            &tokens.colors,
                            window,
                        );
                    }

                    // 3. 三环后半段（depth < 0：三维倾角 180 段平滑景深 + 360 粒子带）
                    paint_rings_half(
                        bounds.origin,
                        &prepaint.frame,
                        mode,
                        &tokens.colors,
                        false,
                        window,
                    );

                    // 4. 西侧子午弧（锚定本机 Agent）
                    paint_west_meridian(
                        bounds.origin,
                        &prepaint.frame,
                        mode,
                        &tokens.colors,
                        window,
                    );

                    // 5. 水平入口与出口导管曲线（活跃 Agent → Core → 活跃 Pool 脊梁线醒目，其余隐退）
                    paint_conduits(bounds.origin, &prepaint.frame, mode, &tokens.colors, window);

                    // 6. ZenPie 4-Path 折面点云核心（2 暗面 + 2 实面 + 对角高光带 + :3625 端口读数）
                    let mut state = shared_paint.borrow_mut();
                    paint_core_point_cloud(
                        bounds,
                        &prepaint.frame,
                        &palette,
                        &tokens,
                        &fonts,
                        prepaint.scale_factor,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 7. 三环前半段（depth >= 0）与纪元对齐线
                    paint_rings_half(
                        bounds.origin,
                        &prepaint.frame,
                        mode,
                        &tokens.colors,
                        true,
                        window,
                    );
                    paint_alignments(bounds.origin, &prepaint.frame, mode, &tokens.colors, window);

                    // 8. 外环工具星点与渐细衍射星芒（II / III 环黄金角 + textHalo 标签）
                    paint_tools(
                        bounds,
                        &prepaint.frame.tools,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        mode,
                        &palette,
                        &tokens,
                        &fonts,
                        prepaint.scale_factor,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 9. I 环模型密钥池（无描边 3D 相位宝石球体 + 前后深度排序 1.5px 卫星 + textHalo 标签）
                    paint_pools(
                        bounds,
                        &prepaint.frame.pools,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        &palette,
                        &tokens,
                        &fonts,
                        prepaint.scale_factor,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 10. 西侧子午弧 Agent 方形像素与 textHalo 标签
                    paint_agents(
                        bounds,
                        &prepaint.frame.agents,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        &palette,
                        &tokens,
                        &fonts,
                        prepaint.scale_factor,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 11. 在途连续请求路由（虚线转移螺线 + 22 段 420ms 彗尾 + 双层像素光子）
                    paint_routes(
                        bounds.origin,
                        &prepaint.frame.routes,
                        &tokens.colors,
                        prepaint.scale_factor,
                        window,
                    );

                    // 12. 左侧仪表区（Geist Pixel Square TPS + tok/s + 24 格居中游标 + 首字延迟/可用密钥 KPI + 4 列调用日志）
                    paint_tps_gauge(
                        bounds,
                        &gauge,
                        prepaint.scale_factor,
                        &tokens,
                        &fonts,
                        &mut state.text_cache,
                        window,
                        cx,
                    );
                    drop(state);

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

        let (toggle_tip, toggle_icon) = match pose {
            CameraPose::Expanded => ("收起天体仪", IconName::ChevronUp),
            CameraPose::Operational => ("展开天体仪", IconName::ChevronDown),
        };
        let toggle_focus = window
            .use_keyed_state("orrery-pose-toggle-focus", cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();

        div()
            .id("orrery-hero")
            .test_support()
            .relative()
            .w_full()
            .h(px(hero_h))
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(if pose == CameraPose::Expanded {
                c.line_strong
            } else {
                c.line
            })
            .child(orrery_canvas)
            // 姿态切换按钮：轻声 26×26 纯图标箭头锚定于 Hero 右下角（right = 14px, bottom = 10px）
            .child(
                div()
                    .id("orrery-pose-toggle-slot")
                    .test_support()
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(10.0))
                    .occlude()
                    .child(
                        div()
                            .id("orrery-pose-toggle")
                            .test_support()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(26.0))
                            .rounded(tokens.radius.md)
                            .text_color(c.ink_3)
                            .track_focus(&toggle_focus)
                            .focus_visible(move |s| {
                                s.shadow(vec![
                                    BoxShadow::new(px(0.0), px(0.0), c.ink)
                                        .blur_radius(px(0.0))
                                        .spread_radius(px(1.5)),
                                ])
                            })
                            .hover(move |s| s.bg(c.hover).text_color(c.ink))
                            .active(move |s| s.bg(c.pressed).text_color(c.ink))
                            .tooltip(move |window, cx| {
                                Tooltip::new(SharedString::from(toggle_tip)).build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_pose(window, cx);
                            }))
                            .child(Icon::new(toggle_icon).size(px_to_rems(14.0))),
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
    let mut best_non_core: Option<(f64, &HitTarget)> = None;
    let mut best_core: Option<(f64, &HitTarget)> = None;
    for region in regions {
        let d = region.center.distance(pt);
        if d <= region.radius_px {
            let slot = if matches!(region.target, HitTarget::Core) {
                &mut best_core
            } else {
                &mut best_non_core
            };
            match slot {
                None => *slot = Some((d, &region.target)),
                Some((best_d, _)) if d < *best_d => *slot = Some((d, &region.target)),
                _ => {}
            }
        }
    }
    best_non_core
        .or(best_core)
        .map(|(_, target)| target.clone())
}

/// 格式化 TPS 主读数：
/// - `>= 1_000_000`（或四舍五入达 1000.0K）：紧凑 `1.0M` 格式；
/// - `>= 10_000`：紧凑 `10.0K` / `999.9K` 格式，绝不撑破 176px 实面；
/// - `>= 1_000`：千分位逗号 `1,234`；
/// - `< 1_000`：整数或一位小数。
pub(crate) fn format_tps_readout(spring: &VernierSpring) -> String {
    let val = spring.display_value().max(0.0);
    let target = spring.target().max(0.0);
    if val >= 999_950.0 {
        return format!("{:.1}M", val / 1_000_000.0);
    }
    if val >= 10_000.0 {
        return format!("{:.1}K", val / 1_000.0);
    }
    let use_integer = target >= 10.0 || (target - target.round()).abs() < 0.05;
    if use_integer {
        let rounded = val.round() as u64;
        if rounded >= 1_000 {
            format_u64_with_commas(rounded)
        } else {
            format!("{rounded}")
        }
    } else {
        format!("{val:.1}")
    }
}

fn format_u64_with_commas(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[inline]
fn light_weight_boost(mode: ThemeMode) -> f32 {
    match mode {
        ThemeMode::Dark => 1.0,
        ThemeMode::Light => 1.18,
    }
}

#[inline]
fn smoothstep_f64(edge0: f64, edge1: f64, x: f64) -> f64 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-12 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 在给定局部坐标处采样精确的椭圆视场底色（供 `textHalo` 无痕擦除背衬使用）。
fn sample_backdrop_color(bounds: Bounds<Pixels>, palette: &OrreryPalette, local_pos: Vec2) -> Hsla {
    let w = f64::from(bounds.size.width).max(1.0);
    let h = f64::from(bounds.size.height).max(1.0);
    let cx = w * f64::from(palette.backdrop_center_x_ratio);
    let cy = h * 0.50;
    let max_rx = (w * f64::from(palette.backdrop_ellipse_width_ratio)).max(1.0);
    let max_ry = (h * f64::from(palette.backdrop_ellipse_height_ratio)).max(1.0);
    let nx = (local_pos.x - cx) / max_rx;
    let ny = (local_pos.y - cy) / max_ry;
    let r_norm = (nx.hypot(ny) as f32).clamp(0.0, 1.0);
    let mid_stop = palette.backdrop_mid_stop.clamp(0.1, 0.9);
    let rgba = if r_norm <= mid_stop {
        lerp_rgba(
            palette.backdrop_center,
            palette.backdrop_mid,
            r_norm / mid_stop,
        )
    } else {
        lerp_rgba(
            palette.backdrop_mid,
            palette.backdrop_edge,
            (r_norm - mid_stop) / (1.0 - mid_stop),
        )
    };
    rgba_to_hsla(rgba)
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

/// Layer 0: 绘制铺满整个 Hero 的弱椭圆视场底色（36 层纯色平滑过渡，消除深色条带，零光晕/零模糊）。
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

/// Layer 1: 绘制 10px 测量点阵方点与零切缝半色调过渡带（100% 不透明 `slab` 方格 10px → 0px）。
fn paint_dot_matrix_and_halftone(
    bounds: Bounds<Pixels>,
    dots: &[MatrixDot],
    plate_x: f64,
    palette: &OrreryPalette,
    colors: &ColorTokens,
    window: &mut Window,
) {
    let base_dot = rgba_to_hsla(palette.grid_dot);
    let base_alpha = palette.grid_dot.a;
    let origin = bounds.origin;
    let viewport_w = f64::from(bounds.size.width);

    // 1. 实面底板随 morph_m 从左侧平滑滑入（plate_x: -132 -> +176），彻底消除 morph_m >= 0.99 的硬跳变
    if plate_x > 0.0 {
        let slab_w = plate_x.min(viewport_w) as f32;
        let slab_rect = Bounds::new(origin, size(px(slab_w), bounds.size.height));
        window.paint_quad(fill(slab_rect, colors.slab));
    }

    // 2. 半色调过渡带（100% 不透明 slab 方格 10px -> 0px）+ 虚材质宇宙点阵（按 1 - u 同步淡出）
    for dot in dots {
        let u = dot.halftone_coverage;
        if u > 0.001 {
            if dot.grid_position.x + 5.0 <= plate_x {
                continue;
            }
            if dot.render_size_px >= 0.25 {
                let rect = square_bounds_centered(origin, dot.grid_position, dot.render_size_px);
                window.paint_quad(fill(rect, colors.slab));
            }
            if u > 0.92 {
                continue;
            }
        }

        if dot.brightness <= 0.015 {
            continue;
        }
        let fade_out = (1.0 - u as f32).clamp(0.0, 1.0);
        let color = match dot.tint {
            NodeStatus::Neutral => {
                let alpha = (base_alpha * dot.brightness as f32 * fade_out).clamp(0.0, 0.78);
                base_dot.alpha(alpha)
            }
            status => {
                let s_color = status_color(status, colors, base_dot);
                let ripple_alpha = ((base_alpha * 1.4
                    + (dot.brightness as f32 - 0.85).max(0.0) * 0.42)
                    * fade_out)
                    .clamp(0.0, 0.78);
                s_color.alpha(ripple_alpha)
            }
        };
        if color.a < 0.008 {
            continue;
        }
        let rect = square_bounds_centered(origin, dot.position, dot.size.as_px());
        window.paint_quad(fill(rect, color));
    }
}

/// 按前后深度（`front_half == false` 为核心后方，`true` 为核心前方）绘制三维倾角三环、精密刻度与 360 粒子带。
fn paint_rings_half(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    mode: ThemeMode,
    colors: &ColorTokens,
    front_half: bool,
    window: &mut Window,
) {
    let fade_ops = (1.0 - 0.68 * frame.morph_m) as f32;
    let light_k = light_weight_boost(mode);
    let tick_ops = (1.0 - frame.morph_m).clamp(0.0, 1.0) as f32;

    for ring in &frame.rings {
        if ring.draw_progress <= 1e-3 {
            continue;
        }
        if ring.has_stroke {
            paint_stroked_ring_half(
                origin, frame, ring, front_half, fade_ops, light_k, colors.ink, window,
            );
        } else {
            paint_ring_ii_particles_half(
                origin, frame, ring, front_half, light_k, colors.ink, window,
            );
        }

        // 精密表盘刻度与纪元刻度（操作态随 1 - m 平滑淡出）
        if tick_ops <= 0.01 {
            continue;
        }
        let max_angle = ring.draw_progress * TAU;
        let epoch_conj_boost: f32 = frame
            .alignments
            .iter()
            .filter(|a| a.inner == ring.id || a.outer == ring.id)
            .map(|a| a.intensity as f32)
            .fold(0.0_f32, f32::max);

        for tick in &ring.ticks {
            if (tick.depth >= 0.0) != front_half {
                continue;
            }
            if ring.has_stroke {
                let rel_angle = (tick.longitude_rad - ring.epoch_longitude_rad).rem_euclid(TAU);
                if rel_angle > max_angle + 1e-4 {
                    continue;
                }
            }
            let facing = tick.depth.max(0.0) as f32;
            let alpha = if !ring.has_stroke {
                // II 环纪元短标
                let base = if tick.depth >= 0.0 { 0.36 } else { 0.14 };
                (base * light_k + epoch_conj_boost * 0.5) * tick_ops
            } else {
                let depth_base = if tick.depth >= 0.0 {
                    0.16 + 0.34 * facing
                } else {
                    0.07
                };
                let tier = if tick.is_epoch {
                    1.7
                } else if tick.is_major {
                    1.25
                } else {
                    0.8
                };
                let conj_add = if tick.is_epoch {
                    epoch_conj_boost * 0.5
                } else {
                    0.0
                };
                (depth_base * tier * fade_ops * light_k + conj_add) * tick_ops
            };
            let alpha = alpha.clamp(0.0, 0.95);
            if alpha < 0.01 {
                continue;
            }
            let stroke_w = if tick.is_epoch {
                px(1.2)
            } else if tick.is_major {
                px(1.0)
            } else {
                px(0.7)
            };

            let mut builder = PathBuilder::stroke(stroke_w);
            builder.move_to(to_window_pt(origin, tick.inner_point));
            builder.line_to(to_window_pt(origin, tick.outer_point));
            if let Ok(path) = builder.build() {
                window.paint_path(path, colors.ink.alpha(alpha));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_stroked_ring_half(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    ring: &RingSnapshot,
    front_half: bool,
    fade_ops: f32,
    light_k: f32,
    ink: Hsla,
    window: &mut Window,
) {
    let total_steps = ((RING_ARC_SEGMENTS as f64) * ring.draw_progress)
        .ceil()
        .max(1.0) as usize;
    let d_theta = (ring.draw_progress * TAU) / (total_steps as f64);
    let is_ring_i = ring.id == RingId::RingI;
    let stroke_w = if is_ring_i { px(1.1) } else { px(0.85) };

    // 18 档平滑深度桶：兼具 180 段真 3D 倾角光滑度、连续景深渐变（无 3 档硬跳变）与高效 GPU 合批
    let mut buckets: Vec<(PathBuilder, bool, f32)> = (0..RING_DEPTH_BUCKETS)
        .map(|b| {
            let frac = (b as f32 + 0.5) / (RING_DEPTH_BUCKETS as f32);
            let alpha = if front_half {
                let al = if is_ring_i {
                    0.20 + 0.34 * frac
                } else {
                    0.12 + 0.22 * frac
                };
                al * fade_ops * light_k
            } else {
                // frac = 0 对应 z = -1（最远），frac = 1 对应 z = 0（侧面）
                let z = frac - 1.0;
                let al = (if is_ring_i { 0.10 } else { 0.06 }) * (1.0 + z * 0.5);
                al * fade_ops * light_k
            };
            (PathBuilder::stroke(stroke_w), false, alpha.clamp(0.0, 0.92))
        })
        .collect();

    let (mut prev_pt, mut prev_depth, _) = ring_point_3d(
        frame.center,
        ring.radius,
        ring.inclination_deg,
        ring.epoch_longitude_rad,
        frame.ez,
        frame.tk,
    );

    for i in 1..=total_steps {
        let a1 = ring.epoch_longitude_rad + (i as f64) * d_theta;
        let (next_pt, next_depth, _) = ring_point_3d(
            frame.center,
            ring.radius,
            ring.inclination_deg,
            a1,
            frame.ez,
            frame.tk,
        );
        let mid_depth = 0.5 * (prev_depth + next_depth);
        if (mid_depth >= 0.0) == front_half {
            let norm = if front_half {
                mid_depth.clamp(0.0, 1.0)
            } else {
                (mid_depth + 1.0).clamp(0.0, 1.0)
            };
            let bucket_ix =
                ((norm * (RING_DEPTH_BUCKETS as f64)).floor() as usize).min(RING_DEPTH_BUCKETS - 1);
            let (builder, used, _) = &mut buckets[bucket_ix];
            builder.move_to(to_window_pt(origin, prev_pt));
            builder.line_to(to_window_pt(origin, next_pt));
            *used = true;
        }
        prev_pt = next_pt;
        prev_depth = next_depth;
    }

    for (builder, used, alpha) in buckets {
        if used
            && alpha >= 0.006
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, ink.alpha(alpha));
        }
    }
}

fn paint_ring_ii_particles_half(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    ring: &RingSnapshot,
    front_half: bool,
    light_k: f32,
    ink: Hsla,
    window: &mut Window,
) {
    let belt_fade = ((1.0 - 0.7 * frame.morph_m) * ring.draw_progress) as f32;
    if belt_fade <= 0.01 {
        return;
    }
    for particle in &ring.particles {
        if (particle.depth >= 0.0) != front_half {
            continue;
        }
        let facing = particle.depth as f32;
        let al = if particle.depth >= 0.0 {
            0.15 + 0.28 * facing
        } else {
            0.06 + 0.04 * (1.0 + facing)
        };
        let alpha = (al * belt_fade * light_k).clamp(0.0, 0.85);
        if alpha < 0.008 {
            continue;
        }
        let rect = square_bounds_centered(origin, particle.position, particle.size.as_px());
        window.paint_quad(fill(rect, ink.alpha(alpha)));
    }
}

/// 绘制西侧子午弧（锚定西侧 Agent 节点，操作态随 1 - m 平滑淡出）。
fn paint_west_meridian(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    mode: ThemeMode,
    colors: &ColorTokens,
    window: &mut Window,
) {
    if frame.west_meridian.len() < 2 {
        return;
    }
    let startup_fade = smoothstep_f64(0.12, 0.68, frame.startup_progress);
    let alpha =
        (0.13 * startup_fade * (1.0 - frame.morph_m) * f64::from(light_weight_boost(mode))) as f32;
    if alpha < 0.005 {
        return;
    }
    let mut builder = PathBuilder::stroke(px(0.8));
    for (idx, pt) in frame.west_meridian.iter().enumerate() {
        let p = to_window_pt(origin, *pt);
        if idx == 0 {
            builder.move_to(p);
        } else {
            builder.line_to(p);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, colors.ink.alpha(alpha.clamp(0.0, 0.45)));
    }
}

/// 纪元刻度经度差 ≤ 3° 时沿该经线绘制带两端柔隐的核心对齐线（展开态可见）。
fn paint_alignments(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    mode: ThemeMode,
    colors: &ColorTokens,
    window: &mut Window,
) {
    if frame.alignments.is_empty() || frame.labels_opacity <= 0.01 || frame.morph_m >= 0.5 {
        return;
    }
    let light_k = light_weight_boost(mode);
    let morph_fade = (1.0 - 2.0 * frame.morph_m).clamp(0.0, 1.0) as f32;
    let segments = 24usize;

    for alignment in &frame.alignments {
        let a_inner = frame.ring_base_radius * alignment.inner.radius_ratio();
        let a_outer = frame.ring_base_radius * alignment.outer.radius_ratio();
        let a_end = a_outer + 12.0;
        let inc_inner = alignment.inner.inclination_deg();
        let inc_outer = alignment.outer.inclination_deg();

        let mut prev: Option<Vec2> = None;
        for n in 0..=segments {
            let frac = (n as f64) / (segments as f64);
            let a = 34.0 + (a_end - 34.0) * frac;
            let inc = if a <= a_inner {
                inc_inner
            } else {
                let u = ((a - a_inner) / (a_outer - a_inner).max(1.0)).clamp(0.0, 1.0);
                inc_inner + (inc_outer - inc_inner) * u
            };
            let (pt, _, _) = ring_point_3d(
                frame.center,
                a,
                inc,
                alignment.longitude_rad,
                frame.ez,
                frame.tk,
            );
            if let Some(p0) = prev {
                let fade_ends = ((n as f32) / 4.0)
                    .min(((segments - n) as f32) / 4.0)
                    .min(1.0);
                let alpha = (0.32
                    * alignment.intensity as f32
                    * fade_ends
                    * morph_fade
                    * frame.labels_opacity as f32
                    * light_k)
                    .clamp(0.0, 0.85);
                if alpha >= 0.008 {
                    let mut builder = PathBuilder::stroke(px(0.8));
                    builder.move_to(to_window_pt(origin, p0));
                    builder.line_to(to_window_pt(origin, pt));
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, colors.ink.alpha(alpha));
                    }
                }
            }
            prev = Some(pt);
        }
    }
}

/// 导管视觉层级：活跃 Agent → Core → 活跃 Pool 脊梁线（1.3px, 0.86 alpha `ink`）；其余隐退（0.13–0.15）；冲突虚线 `err`。
fn paint_conduits(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    mode: ThemeMode,
    colors: &ColorTokens,
    window: &mut Window,
) {
    if frame.labels_opacity <= 0.01 {
        return;
    }
    let intro = frame.labels_opacity as f32;
    let idle_alpha = match mode {
        ThemeMode::Dark => 0.13_f32,
        ThemeMode::Light => 0.15_f32,
    };

    // 先画非选中 Agent 导管，再画选中 Agent 导管压顶，保证主脊梁清晰无遮挡
    for pass_selected in [false, true] {
        for agent in &frame.agents {
            if agent.selected != pass_selected || agent.opacity <= 0.01 {
                continue;
            }
            let vis = (agent.opacity as f32 * intro).clamp(0.0, 1.0);
            let (col, alpha, width, dash) = if agent.selected {
                match agent.status {
                    NodeStatus::Err => (colors.err, 0.90, 1.3, Some((4.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.90, 1.3, None),
                    _ => (colors.ink, 0.86, 1.3, None),
                }
            } else {
                match agent.status {
                    NodeStatus::Err => (colors.err, 0.42, 0.9, Some((2.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.38, 0.9, None),
                    _ => (colors.ink, idle_alpha, 0.8, None),
                }
            };
            stroke_conduit_bezier(
                origin,
                agent.conduit_curve,
                px(width),
                col.alpha((alpha * vis).clamp(0.0, 0.95)),
                dash,
                window,
            );
        }
    }

    // 先画非活跃密钥池导管，再画活跃密钥池导管压顶
    for pass_active in [false, true] {
        for pool in &frame.pools {
            if pool.is_active != pass_active || pool.opacity <= 0.01 {
                continue;
            }
            let vis = (pool.opacity as f32 * intro).clamp(0.0, 1.0);
            let (col, alpha, width, dash) = if pool.is_active {
                match pool.status {
                    NodeStatus::Err => (colors.err, 0.90, 1.3, Some((4.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.90, 1.3, None),
                    _ => (colors.ink, 0.86, 1.3, None),
                }
            } else {
                match pool.status {
                    NodeStatus::Err => (colors.err, 0.42, 0.9, Some((2.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.38, 0.9, None),
                    _ => (colors.ink, idle_alpha, 0.8, None),
                }
            };
            stroke_conduit_bezier(
                origin,
                pool.conduit_curve,
                px(width),
                col.alpha((alpha * vis).clamp(0.0, 0.95)),
                dash,
                window,
            );
        }
    }
}

fn stroke_conduit_bezier(
    origin: Point<Pixels>,
    curve: CubicBezier2D,
    width: Pixels,
    color: Hsla,
    dash: Option<(f64, f64)>,
    window: &mut Window,
) {
    if let Some((dash_len, gap_len)) = dash {
        let samples = 48usize;
        let mut pts = Vec::with_capacity(samples + 1);
        for i in 0..=samples {
            pts.push(curve.eval((i as f64) / (samples as f64)));
        }
        stroke_dashed_polyline(origin, &pts, width, color, dash_len, gap_len, window);
        return;
    }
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

fn stroke_dashed_polyline(
    origin: Point<Pixels>,
    pts: &[Vec2],
    width: Pixels,
    color: Hsla,
    dash_len: f64,
    gap_len: f64,
    window: &mut Window,
) {
    if pts.len() < 2 || dash_len <= 0.1 {
        return;
    }
    let period = dash_len + gap_len.max(0.1);
    let mut builder = PathBuilder::stroke(width);
    let mut has_segments = false;
    let mut accum = 0.0_f64;

    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let seg_len = a.distance(b);
        if seg_len < 1e-4 {
            continue;
        }
        let mut s = 0.0_f64;
        while s < seg_len {
            let phase = (accum + s) % period;
            let in_dash = phase < dash_len;
            let step = if in_dash {
                (dash_len - phase).min(seg_len - s)
            } else {
                (period - phase).min(seg_len - s)
            };
            if in_dash && step > 0.05 {
                let p0 = a.lerp(b, s / seg_len);
                let p1 = a.lerp(b, (s + step) / seg_len);
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                has_segments = true;
            }
            s += step.max(0.05);
        }
        accum += seg_len;
    }

    if has_segments && let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Layer 5: 绘制 ZenPie 4-Path 折面点云核心与 `:3625` 端口读数（无底座、无徽章、无外环）。
#[allow(clippy::too_many_arguments)]
fn paint_core_point_cloud(
    bounds: Bounds<Pixels>,
    frame: &OrreryFrame,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut HashMap<TextCacheKey, ShapedLine>,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = bounds.origin;
    let colors = &tokens.colors;
    for pt in &frame.core_points {
        if pt.alpha <= 0.01 {
            continue;
        }
        let color = if pt.illumination > 0.02 {
            let t = (pt.illumination * 1.2).clamp(0.0, 1.0) as f32;
            let accent = status_color(pt.tint, colors, rgba_to_hsla(palette.star));
            colors
                .ink
                .blend(accent.alpha(t))
                .alpha((pt.alpha as f32).clamp(0.0, 1.0))
        } else {
            colors.ink.alpha((pt.alpha as f32).clamp(0.0, 1.0))
        };
        let side = pt.render_size_px.max(0.65);
        let rect = square_bounds_centered(origin, pt.position, side);
        window.paint_quad(fill(rect, color));
    }

    // `:3625` 端口读数：展开态位于核心下方居中，操作态位于核心右侧，均带 textHalo 擦除背衬
    if frame.labels_opacity > 0.02 {
        let la = frame.labels_opacity as f32;
        let port_expanded_a = ((1.0 - frame.morph_m) as f32 * 0.90 * la).clamp(0.0, 1.0);
        if port_expanded_a > 0.02 {
            let port_pos = Vec2::new(frame.center.x, frame.center.y + 42.0 * frame.core_k - 7.0);
            paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                port_pos,
                ":3625",
                0.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                colors.ink_3.alpha(port_expanded_a),
                TextAlign::Center,
                port_expanded_a,
                scale_factor,
                window,
                cx,
            );
        }
        let port_ops_a = (frame.morph_m as f32 * la).clamp(0.0, 1.0);
        if port_ops_a > 0.02 {
            let port_pos = Vec2::new(frame.center.x + 28.0, frame.center.y - 7.0);
            paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                port_pos,
                ":3625",
                0.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                colors.ink_2.alpha(port_ops_a),
                TextAlign::Left,
                port_ops_a,
                scale_factor,
                window,
                cx,
            );
        }
    }
}

/// Layer 10: 绘制在途请求路由（虚线 `[1, 4]` 转移螺线 + 22 段 420ms 彗尾 + 双层 5px/2px 像素光子）。
fn paint_routes(
    origin: Point<Pixels>,
    routes: &[ProjectedRoute],
    colors: &ColorTokens,
    scale_factor: f64,
    window: &mut Window,
) {
    for route in routes {
        let route_color = status_color(route.status, colors, colors.live);

        // 1. 飞向工具星点时绘制虚线 [1, 4] 三维等角转移螺线
        if route.spiral_opacity > 0.01 && route.spiral_path.len() >= 2 {
            let k = route.spiral_opacity as f32;
            let mut front_seg = Vec::new();
            let mut back_seg = Vec::new();
            for pair in route.spiral_path.windows(2) {
                let (a, _) = pair[0];
                let (b, is_front) = pair[1];
                if is_front {
                    if !back_seg.is_empty() {
                        stroke_dashed_polyline(
                            origin,
                            &back_seg,
                            px(1.0),
                            route_color.alpha(0.25 * k),
                            1.0,
                            4.0,
                            window,
                        );
                        back_seg.clear();
                    }
                    if front_seg.is_empty() {
                        front_seg.push(a);
                    }
                    front_seg.push(b);
                } else {
                    if !front_seg.is_empty() {
                        stroke_dashed_polyline(
                            origin,
                            &front_seg,
                            px(1.0),
                            route_color.alpha(0.55 * k),
                            1.0,
                            4.0,
                            window,
                        );
                        front_seg.clear();
                    }
                    if back_seg.is_empty() {
                        back_seg.push(a);
                    }
                    back_seg.push(b);
                }
            }
            if front_seg.len() >= 2 {
                stroke_dashed_polyline(
                    origin,
                    &front_seg,
                    px(1.0),
                    route_color.alpha(0.55 * k),
                    1.0,
                    4.0,
                    window,
                );
            }
            if back_seg.len() >= 2 {
                stroke_dashed_polyline(
                    origin,
                    &back_seg,
                    px(1.0),
                    route_color.alpha(0.25 * k),
                    1.0,
                    4.0,
                    window,
                );
            }
        }

        // 2. 22 段 420ms 彗尾（新 → 旧衰减，宽 0.6 + r * 1.4）
        if route.trail.len() >= 2 {
            let seg_count = route.trail.len() - 1;
            for ix in 0..seg_count {
                let v0 = route.trail_vis.get(ix).copied().unwrap_or(1.0);
                let v1 = route.trail_vis.get(ix + 1).copied().unwrap_or(1.0);
                let vis = v0.min(v1) as f32;
                if vis <= 0.01 {
                    continue;
                }
                let p0 = route.trail[ix];
                let p1 = route.trail[ix + 1];
                if p0.distance(p1) < 0.15 {
                    continue;
                }
                let r = 1.0 - (ix as f32) / (seg_count as f32);
                let seg_alpha = (r * r * 0.90 * vis).clamp(0.02, 0.92);
                let stroke_w = px(0.6 + r * 1.4);
                let mut builder = PathBuilder::stroke(stroke_w);
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, route_color.alpha(seg_alpha));
                }
            }
        }

        // 3. 双层像素光子（5px 着色外框 @ 0.50 + 2px 明亮内核 @ 1.0；穿越核心内部时隐藏）
        if !route.head_inside_core {
            let dim = if route.phase == crate::orrery::RoutePhase::SpiralToTool && !route.head_front
            {
                0.55_f32
            } else {
                1.0_f32
            };
            let snapped = Vec2::new(
                snap_to_device_pixel(route.head_position.x, scale_factor),
                snap_to_device_pixel(route.head_position.y, scale_factor),
            );
            let outer_rect = square_bounds_centered(origin, snapped, 5.0);
            window.paint_quad(fill(outer_rect, route_color.alpha(0.50 * dim)));
            let nucleus_rect = square_bounds_centered(origin, snapped, 2.0);
            window.paint_quad(fill(nucleus_rect, colors.ink.alpha(dim)));
        }
    }
}

/// Layer 7: 绘制 II / III 环黄金角工具星点、渐细衍射星芒与 `textHalo` 名称标签。
#[allow(clippy::too_many_arguments)]
fn paint_tools(
    bounds: Bounds<Pixels>,
    tools: &[ProjectedTool],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    mode: ThemeMode,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut HashMap<TextCacheKey, ShapedLine>,
    window: &mut Window,
    cx: &mut App,
) {
    let fade = ((1.0 - frame.morph_m).powi(2) * frame.labels_opacity) as f32;
    if fade < 0.02 {
        return;
    }
    let origin = bounds.origin;
    let viewport_width = f64::from(bounds.size.width).max(320.0);
    let star_color = rgba_to_hsla(palette.star);
    let light_k = light_weight_boost(mode);

    for tool in tools {
        if tool.opacity <= 0.01 {
            continue;
        }
        let is_hovered = matches!(hovered, Some(HitTarget::Tool(id)) if id == &tool.id);
        let op = tool.opacity as f32;
        let facing = tool.depth as f32;
        let base_a = if tool.depth >= 0.0 {
            0.38 + 0.28 * facing
        } else {
            0.18
        };
        let rest_color = if is_hovered {
            tokens.colors.ink.alpha((op * fade).clamp(0.0, 1.0))
        } else {
            tokens
                .colors
                .ink
                .alpha((base_a * fade * op * light_k).clamp(0.04, 0.85))
        };
        let dot_rect = square_bounds_centered(origin, tool.position, 2.0);
        window.paint_quad(fill(dot_rect, rest_color));

        // 调用星芒：5 段渐细衍射十字芒线 + 45° 短斜芒 + 3×3 中心方点（零模糊光晕）
        if tool.starburst_intensity > 0.01 {
            let bloom = tool.starburst_intensity as f32;
            let ray_len = 15.0 * f64::from(bloom) + 3.0;
            let c = tool.position;
            let taper_steps = 5usize;

            for (ux, uy) in [(1.0_f64, 0.0_f64), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                for seg in 0..taper_steps {
                    let t0 = (seg as f64) / (taper_steps as f64);
                    let t1 = ((seg + 1) as f64) / (taper_steps as f64);
                    let mid = 0.5 * (t0 + t1);
                    let seg_alpha =
                        (0.95 * bloom * (1.0 - mid as f32).powf(1.5) * op).clamp(0.0, 1.0);
                    let seg_w = (1.1 - 0.6 * mid as f32).max(0.5);
                    if seg_alpha < 0.01 {
                        continue;
                    }
                    let mut b = PathBuilder::stroke(px(seg_w));
                    b.move_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t0, c.y + uy * ray_len * t0),
                    ));
                    b.line_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t1, c.y + uy * ray_len * t1),
                    ));
                    if let Ok(path) = b.build() {
                        window.paint_path(path, star_color.alpha(seg_alpha));
                    }
                }
            }

            let diag_len = ray_len * 0.32;
            let mut diag = PathBuilder::stroke(px(0.7));
            for (dx, dy) in [
                (FRAC_1_SQRT_2, FRAC_1_SQRT_2),
                (-FRAC_1_SQRT_2, FRAC_1_SQRT_2),
                (FRAC_1_SQRT_2, -FRAC_1_SQRT_2),
                (-FRAC_1_SQRT_2, -FRAC_1_SQRT_2),
            ] {
                diag.move_to(to_window_pt(origin, c));
                diag.line_to(to_window_pt(
                    origin,
                    Vec2::new(c.x + dx * diag_len, c.y + dy * diag_len),
                ));
            }
            if let Ok(path) = diag.build() {
                window.paint_path(path, star_color.alpha((0.5 * bloom * op).clamp(0.0, 0.85)));
            }

            let core_rect = square_bounds_centered(origin, c, 3.0);
            window.paint_quad(fill(
                core_rect,
                star_color.alpha((bloom + 0.2).min(1.0) * op),
            ));
        }

        // 仅在悬停或星芒绽放且处于展开态时展示带 textHalo 的工具名称
        if (is_hovered || tool.starburst_intensity > 0.20) && frame.morph_m < 0.5 {
            let text_alpha = if is_hovered {
                (op * fade).clamp(0.0, 1.0)
            } else {
                (tool.starburst_intensity as f32 * op * fade).clamp(0.0, 1.0)
            };
            let label_color = if tool.starburst_intensity > 0.20 {
                star_color.alpha(text_alpha)
            } else {
                tokens.colors.ink.alpha(text_alpha)
            };
            let on_right = tool.position.x >= frame.center.x;
            let text_x = tool.position.x + if on_right { 12.0 } else { -12.0 };
            let text_y = tool.position.y - 7.0;
            let max_w = if on_right {
                (viewport_width - 24.0 - text_x).max(24.0)
            } else {
                (text_x - 24.0).max(24.0)
            };
            paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                Vec2::new(text_x, text_y),
                &tool.label,
                max_w,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                label_color,
                if on_right {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                },
                text_alpha,
                scale_factor,
                window,
                cx,
            );
        }
    }
}

/// Layer 8: 绘制 I 环模型密钥池（无描边宝石比例 3D 相位球体 + 前后深度排序 1.5px 卫星 + `textHalo` 名称与计数）。
#[allow(clippy::too_many_arguments)]
fn paint_pools(
    bounds: Bounds<Pixels>,
    pools: &[ProjectedPool],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut HashMap<TextCacheKey, ShapedLine>,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let origin = bounds.origin;
    let viewport_width = f64::from(bounds.size.width).max(320.0);
    let m = frame.morph_m;

    for pool in pools {
        if pool.opacity <= 0.01 {
            continue;
        }
        let la = (pool.opacity * frame.labels_opacity) as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Pool(id)) if id == &pool.id);
        let is_lit = pool.is_active || is_hovered;
        let is_status = matches!(pool.status, NodeStatus::Warn | NodeStatus::Err);
        let sphere_col = match pool.status {
            NodeStatus::Warn => c.warn,
            NodeStatus::Err => c.err,
            NodeStatus::Live => c.live,
            NodeStatus::Neutral => c.ink,
        };

        // 宝石比例半径：展开 4.4 / 3.2px，操作 2.8 / 2.2px，加上抵达微闪
        let r_expanded = if is_lit { 4.4 } else { 3.2 };
        let r_ops = if is_lit { 2.8 } else { 2.2 };
        let radius = r_expanded + (r_ops - r_expanded) * m + pool.glint * 1.2;
        let lit_alpha = (if is_lit || is_status { 0.95 } else { 0.55 }) * la;

        // 1. 绕池 1.5px 微卫星按前后深度分两次绘制（移除卡通 13.5px 轨道椭圆线）
        let moon_a = ((1.0 - m) as f32 * la).clamp(0.0, 1.0);
        let paint_moon = |sat: &crate::orrery::ProjectedKeySatellite, window: &mut Window| {
            let depth_mul = (0.65 + 0.35 * sat.depth) as f32;
            let base = (if is_lit { 0.85 } else { 0.45 }) * depth_mul * moon_a;
            let col = match sat.status {
                NodeStatus::Warn => c.warn.alpha(base.max(0.85 * moon_a)),
                NodeStatus::Err => c.err.alpha(base.max(0.85 * moon_a)),
                NodeStatus::Live => c.live.alpha(base),
                NodeStatus::Neutral => c.ink.alpha(base),
            };
            let snapped = Vec2::new(
                snap_to_device_pixel(sat.position.x, scale_factor),
                snap_to_device_pixel(sat.position.y, scale_factor),
            );
            let rect = square_bounds_centered(origin, snapped, 1.5);
            window.paint_quad(fill(rect, col));
        };

        if moon_a > 0.02 {
            for sat in &pool.satellites {
                if sat.depth < 0.0 {
                    paint_moon(sat, window);
                }
            }
        }

        // 2. 无描边 3D 相位宝石球体（0.22 暗面 + 真实 3D 视角到核心 cosPhase 晨昏线）
        let cos_phase = if m < 0.5 {
            let w = pool.world_pos;
            let len = (w.x * w.x + w.y * w.y + w.z * w.z).sqrt().max(1.0);
            let sin_e = frame.ez;
            let cos_e = (1.0 - sin_e * sin_e).max(0.0).sqrt();
            (-w.y * sin_e - w.z * cos_e) / len
        } else {
            0.0
        };
        paint_phase_sphere(
            to_window_pt(origin, pool.position),
            radius,
            pool.light_dir_to_core,
            cos_phase,
            sphere_col,
            lit_alpha,
            window,
        );

        if moon_a > 0.02 {
            for sat in &pool.satellites {
                if sat.depth >= 0.0 {
                    paint_moon(sat, window);
                }
            }
        }

        // 3. 密钥池名称与 `可用/总数` 读数（全部配 textHalo 擦除背衬，环线永不穿透文字）
        if frame.labels_opacity > 0.05 {
            let title_color = match pool.status {
                NodeStatus::Warn => c.warn.alpha(la),
                NodeStatus::Err => c.err.alpha(la),
                NodeStatus::Live => c.live.alpha(la),
                NodeStatus::Neutral => {
                    if is_lit {
                        c.ink.alpha(la)
                    } else {
                        c.ink_3.alpha(la)
                    }
                }
            };
            let count_color = match pool.status {
                NodeStatus::Warn => c.warn.alpha(la),
                NodeStatus::Err => c.err.alpha(la),
                _ => {
                    if is_lit {
                        c.ink_2.alpha(la)
                    } else {
                        c.ink_4.alpha(la)
                    }
                }
            };

            let font_px = 12.0 - 1.0 * (m as f32);
            let lx = pool.position.x + (19.0 + (10.0 - 19.0) * m);
            let text_y = pool.position.y - f64::from(font_px) * 0.62;
            // 右下角 26×26 切换按钮在 bottom=10, right=14，若处于底部重叠区则留出 44px 右边界
            let hero_h = f64::from(bounds.size.height);
            let right_limit = if text_y > hero_h - 44.0 {
                viewport_width - 48.0
            } else {
                viewport_width - 20.0
            };

            let count_text = format!("{}/{}", pool.available_keys, pool.total_keys);
            let count_w = measure_cached_text_width(
                text_cache,
                &count_text,
                0.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                count_color,
                scale_factor,
                window,
            );
            let max_name_w = (right_limit - lx - count_w - 8.0).max(20.0);

            let name_w = paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                Vec2::new(lx, text_y),
                &pool.label,
                max_name_w,
                fonts.sans.clone(),
                0,
                font_px,
                FontWeight::MEDIUM,
                title_color,
                TextAlign::Left,
                la,
                scale_factor,
                window,
                cx,
            );

            let sub_x = (lx + name_w + 8.0)
                .max(lx + 72.0 - 6.0 * m)
                .min(right_limit - count_w);
            paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                Vec2::new(sub_x, text_y + 0.5),
                &count_text,
                0.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                count_color,
                TextAlign::Left,
                la,
                scale_factor,
                window,
                cx,
            );
        }
    }
}

/// 绘制无描边、0.22 暗面 + 真实 3D `cosPhase` 晨昏线的宝石比例行星球体。
#[allow(clippy::too_many_arguments)]
fn paint_phase_sphere(
    center: Point<Pixels>,
    radius: f64,
    light_dir: Vec2,
    cos_phase: f64,
    col: Hsla,
    lit_alpha: f32,
    window: &mut Window,
) {
    if radius <= 0.3 || lit_alpha <= 0.01 {
        return;
    }

    // 1. 细腻暗面整圆（0.22 倍透明度，无任何硬描边）
    if let Some(base_circle) = build_filled_ellipse(center, radius, radius) {
        window.paint_path(base_circle, col.alpha((0.22 * lit_alpha).clamp(0.0, 1.0)));
    }

    // 2. 朝向核心的受光相位面：外半圆 + 真实 3D cosPhase 晨昏线椭圆弧
    let dir = light_dir.normalized_or(Vec2::new(-1.0, 0.0));
    let perp = Vec2::new(-dir.y, dir.x);
    let cx = f64::from(center.x);
    let cy = f64::from(center.y);

    let mut phase = PathBuilder::fill();
    let outer_steps = 18usize;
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
    // cos_phase > 0（凸月，背向核心侧延伸），cos_phase < 0（蛾眉月，向受光侧内收）
    let terminator_x = -cos_phase.clamp(-0.98, 0.98) * radius;
    for i in 1..terminator_steps {
        let a = 0.5 * PI - PI * (i as f64) / (terminator_steps as f64);
        let px_v = cx + terminator_x * a.cos() * dir.x + radius * a.sin() * perp.x;
        let py_v = cy + terminator_x * a.cos() * dir.y + radius * a.sin() * perp.y;
        phase.line_to(point(px(px_v as f32), px(py_v as f32)));
    }
    phase.close();
    if let Ok(path) = phase.build() {
        window.paint_path(path, col.alpha(lit_alpha.clamp(0.0, 1.0)));
    }
}

/// Layer 9: 绘制西侧子午弧上的 Agent 方形像素（选中实心、未选中空心）与带 `textHalo` 的标签。
#[allow(clippy::too_many_arguments)]
fn paint_agents(
    bounds: Bounds<Pixels>,
    agents: &[ProjectedAgent],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut HashMap<TextCacheKey, ShapedLine>,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let origin = bounds.origin;
    let m = frame.morph_m;

    for agent in agents {
        if agent.opacity <= 0.01 {
            continue;
        }
        let la = (agent.opacity * frame.labels_opacity) as f32;
        let op = agent.opacity as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Agent(id)) if id == &agent.id);
        let is_err = agent.status == NodeStatus::Err;
        let is_pend = agent.status == NodeStatus::Warn;
        let col = if is_err {
            c.err
        } else if is_pend && !agent.selected {
            c.warn
        } else {
            c.ink
        };

        let s_exp = if agent.selected { 6.0 } else { 5.0 };
        let s_ops = if agent.selected { 4.5 } else { 3.5 };
        let sq_side = s_exp + (s_ops - s_exp) * m;
        let snapped = Vec2::new(agent.position.x.round(), agent.position.y.round());
        let rect = square_bounds_centered(origin, snapped, sq_side);

        if agent.selected {
            window.paint_quad(fill(rect, col.alpha(op)));
        } else {
            let bg = sample_backdrop_color(bounds, palette, snapped);
            window.paint_quad(fill(rect, bg.alpha(op)));
            let border_a = if is_err || is_pend { 0.85 } else { 0.50 };
            window.paint_quad(outline(
                rect,
                col.alpha((border_a * op).clamp(0.0, 1.0)),
                BorderStyle::Solid,
            ));
        }

        if is_hovered {
            let outer = square_bounds_centered(origin, snapped, sq_side + 4.0);
            window.paint_quad(outline(outer, c.line_strong.alpha(op), BorderStyle::Solid));
        }

        // Agent 名称标签（右对齐在方点左侧，不压入 176px 实面底板，带 textHalo）
        if frame.labels_opacity > 0.05 {
            let label_color = if is_err {
                c.err.alpha(la)
            } else if agent.selected || is_hovered {
                c.ink.alpha(la)
            } else {
                c.ink_3.alpha(la)
            };
            let font_px = 12.0 - 1.0 * (m as f32);
            let lx = snapped.x - (13.0 + (9.0 - 13.0) * m);
            let min_safe_x = OPERATIONAL_SLAB_WIDTH_PX + 10.0;
            let max_label_w = (lx - min_safe_x).max(24.0);
            let text_y = snapped.y - f64::from(font_px) * 0.62;

            paint_text_with_halo(
                bounds,
                palette,
                text_cache,
                Vec2::new(lx, text_y),
                &agent.label,
                max_label_w,
                fonts.sans.clone(),
                0,
                font_px,
                FontWeight::MEDIUM,
                label_color,
                TextAlign::Right,
                la,
                scale_factor,
                window,
                cx,
            );
        }
    }
}

/// Layer 11: 绘制左侧仪表区（Geist Pixel Square TPS + `tok/s` + 24 格居中游标 + `首字延迟`/`可用密钥` KPI + 4 列调用日志）。
#[allow(clippy::too_many_arguments)]
fn paint_tps_gauge(
    bounds: Bounds<Pixels>,
    gauge: &GaugeSnapshot,
    scale_factor: f64,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    text_cache: &mut HashMap<TextCacheKey, ShapedLine>,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let origin = bounds.origin;
    let m = gauge.morph_m.clamp(0.0, 1.0);
    let hero_h = f64::from(bounds.size.height);

    let left_x = 24.0_f64;
    let readout_font_px = tokens.typography.readout_hero.size_px
        + (tokens.typography.readout.size_px - tokens.typography.readout_hero.size_px) * m as f32;
    // 展开态 top = 22px；操作态在 86px 底板内垂直居中整组读数（24px TPS + 6px + 8px Vernier + 4px + 14px ms = 56px -> top = 15px）
    let readout_top_y = 22.0 + ((hero_h - 56.0) * 0.5 - 22.0) * m;

    let readout_color = if gauge.tip_is_live { c.ink } else { c.ink_2 };
    let readout_w = paint_cached_text(
        origin,
        text_cache,
        Vec2::new(left_x, readout_top_y),
        &gauge.formatted_tps,
        0.0,
        fonts.readout.clone(),
        2,
        readout_font_px,
        FontWeight::NORMAL,
        readout_color,
        TextAlign::Left,
        scale_factor,
        window,
        cx,
    );

    // `tok/s` 单位标签（11px mono，紧随主读数右侧基线对齐）
    let unit_y = readout_top_y + f64::from(readout_font_px)
        - f64::from(tokens.typography.label.size_px)
        - 2.0;
    paint_cached_text(
        origin,
        text_cache,
        Vec2::new(left_x + readout_w + 6.0, unit_y),
        "tok/s",
        0.0,
        fonts.mono.clone(),
        1,
        tokens.typography.label.size_px,
        FontWeight::NORMAL,
        c.ink_3,
        TextAlign::Left,
        scale_factor,
        window,
        cx,
    );

    // 24 格垂直居中游标刻度尺（unlit 0.55 opacity, lit 0.90 ink_2, tip 8px live/warn）
    let vernier_center_y = readout_top_y + f64::from(readout_font_px) + 6.0 + 4.0;
    paint_vernier_scale(
        origin,
        left_x,
        vernier_center_y,
        gauge.vernier_ratio,
        gauge.tip_is_live,
        gauge.is_degraded,
        scale_factor,
        c,
        window,
    );

    let ttft_text = gauge
        .ttft_ms
        .map_or_else(|| "—".to_owned(), |ms| format!("{ms} ms"));
    let keys_text = gauge
        .key_counts
        .map_or_else(|| "—".to_owned(), |(ok, total)| format!("{ok} / {total}"));

    // 展开态 KPI 行：首字延迟 & 可用密钥（随收起平滑淡出）
    let meta_fade = (1.0 - m / 0.45).clamp(0.0, 1.0) as f32;
    if meta_fade > 0.02 {
        let meta_y = vernier_center_y + 14.0;
        let val_color = if gauge.is_degraded {
            c.warn.alpha(meta_fade)
        } else {
            c.ink_2.alpha(meta_fade)
        };
        let key_label_color = c.ink_3.alpha(meta_fade);

        // Col 1: 首字延迟
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(left_x, meta_y),
            "首字延迟",
            0.0,
            fonts.sans.clone(),
            0,
            tokens.typography.label.size_px,
            FontWeight::NORMAL,
            key_label_color,
            TextAlign::Left,
            scale_factor,
            window,
            cx,
        );
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(left_x, meta_y + 15.0),
            &ttft_text,
            0.0,
            fonts.mono.clone(),
            1,
            tokens.typography.mono.size_px,
            FontWeight::MEDIUM,
            val_color,
            TextAlign::Left,
            scale_factor,
            window,
            cx,
        );

        // Col 2: 可用密钥
        let col2_x = left_x + 68.0;
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(col2_x, meta_y),
            "可用密钥",
            0.0,
            fonts.sans.clone(),
            0,
            tokens.typography.label.size_px,
            FontWeight::NORMAL,
            key_label_color,
            TextAlign::Left,
            scale_factor,
            window,
            cx,
        );
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(col2_x, meta_y + 15.0),
            &keys_text,
            0.0,
            fonts.mono.clone(),
            1,
            tokens.typography.mono.size_px,
            FontWeight::MEDIUM,
            val_color,
            TextAlign::Left,
            scale_factor,
            window,
            cx,
        );
    }

    // 操作态实面底板内：游标刻度尺下方增加紧凑首字延迟读数（`XX ms`）
    let compact_ms_fade = smoothstep_f64(0.35, 0.85, m) as f32;
    if compact_ms_fade > 0.02 {
        let ms_color = if gauge.is_degraded {
            c.warn.alpha(compact_ms_fade)
        } else {
            c.ink_3.alpha(compact_ms_fade)
        };
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(left_x, vernier_center_y + 7.0),
            &ttft_text,
            0.0,
            fonts.mono.clone(),
            1,
            tokens.typography.label.size_px,
            FontWeight::NORMAL,
            ms_color,
            TextAlign::Left,
            scale_factor,
            window,
            cx,
        );
    }

    // 展开态左下角：4 列等宽调用日志 `HH:MM:SS  Agent  Target  XXms`（自然大气透明度衰减 1.0 → 0.58 → 0.34，无方点无 `->`）
    if !gauge.recent_calls.is_empty() && m < 0.55 && gauge.labels_opacity > 0.05 {
        let base_fade = ((1.0 - m / 0.55) * gauge.labels_opacity).clamp(0.0, 1.0) as f32;
        let row_h = 18.0;
        let count = gauge.recent_calls.len().min(MAX_RECENT_CALLS_DISPLAY);
        let start_y = (hero_h - 16.0 - (count as f64) * row_h).max(vernier_center_y + 56.0);
        const ROW_OPACITIES: [f32; 3] = [1.0, 0.58, 0.34];

        let col_ts_x = left_x;
        let col_ag_x = left_x + 60.0;
        let col_tar_x = left_x + 140.0;
        let col_ms_right_x = left_x + 272.0;

        for (ix, rec) in gauge.recent_calls.iter().take(count).enumerate() {
            let row_fade = base_fade * ROW_OPACITIES.get(ix).copied().unwrap_or(0.34);
            if row_fade <= 0.01 {
                continue;
            }
            let y = start_y + (ix as f64) * row_h;

            // Col 1: HH:MM:SS
            let ts_str = rec.timestamp.as_deref().unwrap_or("—");
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_ts_x, y),
                ts_str,
                54.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                c.ink_3.alpha(row_fade),
                TextAlign::Left,
                scale_factor,
                window,
                cx,
            );

            // Col 2: Agent
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_ag_x, y),
                rec.agent_label.as_ref(),
                74.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                c.ink.alpha(row_fade),
                TextAlign::Left,
                scale_factor,
                window,
                cx,
            );

            // Col 3: Target model / tool
            let tar_col = if rec.is_tool {
                c.live.alpha(row_fade)
            } else {
                c.ink_3.alpha(row_fade)
            };
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_tar_x, y),
                rec.pool_label.as_ref(),
                88.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                tar_col,
                TextAlign::Left,
                scale_factor,
                window,
                cx,
            );

            // Col 4: Latency (right-aligned)
            let ms_text = format!("{}ms", rec.latency_ms);
            let ms_col = match rec.status {
                NodeStatus::Warn => c.warn.alpha(row_fade),
                NodeStatus::Err => c.err.alpha(row_fade),
                _ => c.ink_3.alpha(row_fade),
            };
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_ms_right_x, y),
                &ms_text,
                44.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::NORMAL,
                ms_col,
                TextAlign::Right,
                scale_factor,
                window,
                cx,
            );
        }
    }
}

/// 绘制 24 格垂直居中游标刻度尺（`align-items: center`，未点亮 `0.55` 透明度）。
#[allow(clippy::too_many_arguments)]
fn paint_vernier_scale(
    origin: Point<Pixels>,
    left_x: f64,
    center_y: f64,
    ratio: f64,
    tip_is_live: bool,
    is_degraded: bool,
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
    let tip_color = if is_degraded {
        colors.warn
    } else if tip_is_live {
        colors.live
    } else {
        colors.ink_3
    };

    for ix in 0..VERNIER_TICK_COUNT {
        let is_tip = ix == tip_ix;
        let is_major = ix % VERNIER_MAJOR_EVERY == 0;
        let is_lit = ix < tip_ix;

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
            colors.ink_2.alpha(0.90)
        } else {
            colors.line_strong.alpha(0.55)
        };

        let x = snap_to_device_pixel(left_x + (ix as f64) * pitch, scale_factor);
        let y = snap_to_device_pixel(center_y - h * 0.5, scale_factor);
        let rect = Bounds::new(
            to_window_pt(origin, Vec2::new(x, y)),
            size(px(tick_w as f32), px(h as f32)),
        );
        window.paint_quad(fill(rect, color));
    }
}

#[inline]
fn color_cache_bits(c: Hsla) -> u32 {
    let rgba: Rgba = c.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

#[allow(clippy::too_many_arguments)]
fn get_or_shape_cached<'a>(
    cache: &'a mut HashMap<TextCacheKey, ShapedLine>,
    text: &str,
    max_width: f64,
    family: SharedString,
    family_tag: u8,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    scale_factor: f64,
    window: &Window,
) -> &'a ShapedLine {
    let key = TextCacheKey {
        text: text.to_owned(),
        max_width_px: if max_width > 0.0 {
            max_width.round() as i32
        } else {
            0
        },
        family_tag,
        font_size_tenths: (font_size_px * 10.0).round() as i32,
        weight_num: weight.0 as u16,
        color_rgba_bits: color_cache_bits(color),
        scale_hundredths: (scale_factor * 100.0).round() as i32,
    };
    if !cache.contains_key(&key) {
        if cache.len() >= MAX_TEXT_CACHE_ENTRIES {
            cache.clear();
        }
        let shaped = if max_width > 0.0 {
            shape_canvas_text_truncated(
                text,
                max_width,
                family,
                font_size_px,
                weight,
                color,
                window,
            )
        } else {
            shape_canvas_text(text, family, font_size_px, weight, color, window)
        };
        cache.insert(key.clone(), shaped);
    }
    cache.get(&key).expect("just inserted shaped line in cache")
}

#[allow(clippy::too_many_arguments)]
fn measure_cached_text_width(
    cache: &mut HashMap<TextCacheKey, ShapedLine>,
    text: &str,
    max_width: f64,
    family: SharedString,
    family_tag: u8,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    scale_factor: f64,
    window: &Window,
) -> f64 {
    let line = get_or_shape_cached(
        cache,
        text,
        max_width,
        family,
        family_tag,
        font_size_px,
        weight,
        color,
        scale_factor,
        window,
    );
    f64::from(line.width())
}

/// 绘制带局部视场匹配 `textHalo` 擦除背衬的画布文字，确保轨道环与导管永不穿透文字。
#[allow(clippy::too_many_arguments)]
fn paint_text_with_halo(
    bounds: Bounds<Pixels>,
    palette: &OrreryPalette,
    cache: &mut HashMap<TextCacheKey, ShapedLine>,
    pos: Vec2,
    text: &str,
    max_width: f64,
    family: SharedString,
    family_tag: u8,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    halo_alpha: f32,
    scale_factor: f64,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let shaped = get_or_shape_cached(
        cache,
        text,
        max_width,
        family,
        family_tag,
        font_size_px,
        weight,
        color,
        scale_factor,
        window,
    );
    let w = f64::from(shaped.width());
    let h = f64::from(font_size_px) * 1.25;
    let draw_x = match align {
        TextAlign::Left => pos.x,
        TextAlign::Center => pos.x - w * 0.5,
        TextAlign::Right => pos.x - w,
    };

    if halo_alpha > 0.02 && w > 0.5 {
        let pad_x = 3.0;
        let pad_y = 1.0;
        let center_sample = Vec2::new(draw_x + w * 0.5, pos.y + h * 0.5);
        let halo_col = sample_backdrop_color(bounds, palette, center_sample)
            .alpha((0.92 * halo_alpha).clamp(0.0, 0.96));
        let halo_bounds = Bounds::new(
            to_window_pt(bounds.origin, Vec2::new(draw_x - pad_x, pos.y - pad_y)),
            size(px((w + pad_x * 2.0) as f32), px((h + pad_y * 2.0) as f32)),
        );
        window.paint_quad(fill(halo_bounds, halo_col));
    }

    let line_h = px((font_size_px * 1.4).round());
    let _ = shaped.paint(
        to_window_pt(bounds.origin, Vec2::new(draw_x, pos.y)),
        line_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    w
}

#[allow(clippy::too_many_arguments)]
fn paint_cached_text(
    origin: Point<Pixels>,
    cache: &mut HashMap<TextCacheKey, ShapedLine>,
    pos: Vec2,
    text: &str,
    max_width: f64,
    family: SharedString,
    family_tag: u8,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    align: TextAlign,
    scale_factor: f64,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let shaped = get_or_shape_cached(
        cache,
        text,
        max_width,
        family,
        family_tag,
        font_size_px,
        weight,
        color,
        scale_factor,
        window,
    );
    let w = f64::from(shaped.width());
    let draw_x = match align {
        TextAlign::Left => pos.x,
        TextAlign::Center => pos.x - w * 0.5,
        TextAlign::Right => pos.x - w,
    };
    let line_h = px((font_size_px * 1.4).round());
    let _ = shaped.paint(
        to_window_pt(origin, Vec2::new(draw_x, pos.y)),
        line_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    w
}

fn shape_canvas_text(
    text: &str,
    family: SharedString,
    font_size_px: f32,
    weight: FontWeight,
    color: Hsla,
    window: &Window,
) -> ShapedLine {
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
) -> ShapedLine {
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

        // 千分位逗号与极值紧凑格式（防止 999,999 撑破 176px 实面底板）
        spring.set_target(1_234.0, true);
        assert_eq!(format_tps_readout(&spring), "1,234");
        spring.set_target(10_000.0, true);
        assert_eq!(format_tps_readout(&spring), "10.0K");
        spring.set_target(142_300.0, true);
        assert_eq!(format_tps_readout(&spring), "142.3K");
        spring.set_target(999_999.0, true);
        assert_eq!(format_tps_readout(&spring), "1.0M");
        spring.set_target(1_500_000.0, true);
        assert_eq!(format_tps_readout(&spring), "1.5M");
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

        // 1. 空场景（浅色展开态 344px）：无 Agent/Pool/Tool 命中区，仅保留可切换姿态的核心区
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert_eq!(h.pose(), CameraPose::Expanded);
            assert!((h.hero_height() - HERO_HEIGHT_EXPANDED_PX).abs() < 1e-6);
            assert_eq!(h.formatted_tps(), "0");
            assert!(
                h.last_hit_regions()
                    .iter()
                    .all(|r| matches!(r.target, HitTarget::Core))
            );
        });

        // 2. 激活场景 + 路由 + 真实调用记录 + KPI + 游标弹簧（浅色展开态）
        vcx.update(|window, cx| {
            hero.update(cx, |h, cx| {
                h.sync_scene(&sample_scene(), cx);
                h.set_tps(142.0, cx);
                h.set_ttft_ms(Some(38), cx);
                h.set_key_counts(14, 16, cx);
                h.set_agent_status("codex", NodeStatus::Err, cx);
                h.set_recent_calls(
                    vec![
                        OrreryCallRecord::new("req-1", "Claude", "opus-4-6", 38, NodeStatus::Warn)
                            .with_timestamp("13:02:15"),
                        OrreryCallRecord::new(
                            "req-2",
                            "Claude",
                            "context7",
                            14,
                            NodeStatus::Neutral,
                        )
                        .with_timestamp("13:02:12")
                        .with_is_tool(true),
                    ],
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
            assert_eq!(h.ttft_ms(), Some(38));
            assert_eq!(h.key_counts(), Some((14, 16)));
            assert!(h.last_hit_regions().len() > 1);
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

            // 通过右下角 26×26 纯图标切换按钮切换至操作态并确认锚定右下角、Hero 高度同步变化
            let hero_bounds_before = window.find("orrery-hero").bounds();
            let hero_h_before = f64::from(hero_bounds_before.size.height);
            assert!((hero_h_before - HERO_HEIGHT_EXPANDED_PX).abs() < 0.5);

            let toggle_bounds_before = window.find("orrery-pose-toggle-slot").bounds();
            assert!((f64::from(toggle_bounds_before.size.width) - 26.0).abs() < 0.5);
            assert!((f64::from(toggle_bounds_before.size.height) - 26.0).abs() < 0.5);
            window.click("orrery-pose-toggle-slot", cx);
            assert_eq!(*last_pose.borrow(), Some(CameraPose::Operational));
            assert_eq!(hero.read(cx).pose(), CameraPose::Operational);

            let hero_bounds_after = window.find("orrery-hero").bounds();
            let toggle_bounds_after = window.find("orrery-pose-toggle-slot").bounds();
            assert_eq!(
                toggle_bounds_before.origin.x, toggle_bounds_after.origin.x,
                "pose toggle button horizontal anchor must stay fixed across poses"
            );
            let bottom_gap = f64::from(
                (hero_bounds_after.origin.y + hero_bounds_after.size.height)
                    - (toggle_bounds_after.origin.y + toggle_bounds_after.size.height),
            );
            // 10px bottom inset + 1px border_b_1 = 11px from outer hero border box
            assert!(
                (bottom_gap - 11.0).abs() < 0.5,
                "pose toggle must anchor 10px above bottom border (11px from outer edge), got {bottom_gap}"
            );
            let hero_h_after = f64::from(hero_bounds_after.size.height);
            assert!((hero_h_after - HERO_HEIGHT_OPERATIONAL_PX).abs() < 0.5);

            // 点击 ZenPie 核心点云区域同样可切换回展开态
            let (ops_origin, ops_regions) = {
                let h = hero.read(cx);
                let origin = h.shared.borrow().last_bounds.origin;
                (origin, h.last_hit_regions())
            };
            let core_region = ops_regions
                .iter()
                .find(|r| matches!(r.target, HitTarget::Core))
                .expect("core hit region exists");
            let core_pt = point(
                ops_origin.x + px(core_region.center.x as f32),
                ops_origin.y + px(core_region.center.y as f32),
            );
            window.pointer_down(core_pt, MouseButton::Left, cx);
            window.pointer_up(core_pt, MouseButton::Left, cx);
            assert_eq!(*last_pose.borrow(), Some(CameraPose::Expanded));
            assert_eq!(hero.read(cx).pose(), CameraPose::Expanded);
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
