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
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, BorderStyle, Bounds, BoxShadow, Context, Corners, EventEmitter, Font, FontWeight, Hitbox,
    HitboxBehavior, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, PathBuilder, Pixels, Point, Render, RenderImage, Rgba,
    ShapedLine, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    TestSupportExt as _, TextAlign, TextRun, Window, canvas, div, fill, font, outline, point, px,
    size,
};
use image::{Frame, RgbaImage};

pub use crate::orrery::AgentOrreryMeta;
use crate::orrery::{
    CachedBaseDotGrid, CameraPose, CubicBezier2D, DOT_GRID_SPACING_PX, DirectionalRipple,
    HERO_HEIGHT_OPERATIONAL_PX, HitRegion, HitTarget, NodeStatus, OPERATIONAL_SLAB_WIDTH_PX,
    OrreryFrame, OrreryPalette, OrrerySceneInput, OrrerySimulation, ProjectedAgent, ProjectedPool,
    ProjectedRoute, ProjectedTool, RgbaColor, RingId, RingSnapshot, RouteRequest, Vec2,
    VernierSpring, ring_point_3d, snap_to_device_pixel, vernier_metrics,
};
use crate::theme::{FontFamilies, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ColorTokens, DesignTokens, ThemeMode};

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

/// 环弧几何分段数量（180 段平滑三维椭圆弧 + 连续景深透明度）。
const RING_ARC_SEGMENTS: usize = 180;

/// 单半球环弧透明度分级桶数（8 档平滑渐变，大幅降低 GPU 路径提交次数）。
const RING_DEPTH_BUCKETS: usize = 8;

/// 环刻度合批桶数（单半球最多 6 档，双半球合计 ≤ 12 次 `paint_path`，替代 ~121 次逐条提交）。
const TICK_DEPTH_BUCKETS: usize = 6;

/// 三次贝塞尔曲线拟合四分之一圆/椭圆的经典控制点系数 `4/3 * (√2 - 1)`。
const ELLIPSE_KAPPA: f64 = 0.552_284_749_830_793_6;

/// 画布排版文字缓存上限（采用 LRU 分批淘汰，避免淡入淡出期间整表清空抖动）。
const MAX_TEXT_CACHE_ENTRIES: usize = 512;

/// 悬停切换后的短时高频过渡窗口（匹配 `DESIGN.md` 110–140ms 悬停反馈）。
const HOVER_TRANSITION_WINDOW: Duration = Duration::from_millis(160);

/// Zed ProMotion 交互后高刷保持窗口（1.0s）：交互结束后保持原生 VSync 不降频，避免 macOS ProMotion 中途降频卡顿。
const PROMOTION_POST_INPUT_HOLD: Duration = Duration::from_secs(1);

/// 120Hz ProMotion 检测阈值：当实测 VSync 帧间隔低于 `1/90s` 时，静默巡航可按整数 2 分频锁定 60fps（零抖动且减半 GPU 唤醒）。
const HIGH_REFRESH_DT_THRESHOLD_SECS: f64 = 1.0 / 90.0;

/// 离屏 2× Retina 底图纹理最大物理尺寸上限（单张专属纹理，避免极端屏幕内存膨胀）。
const MAX_BACKDROP_TEX_WIDTH: u32 = 4096;
const MAX_BACKDROP_TEX_HEIGHT: u32 = 2048;

/// 32 帧预烘焙 `96×24` 宇宙呼吸光罩纹理参数（`32 × 96 × 24 × 4 = 294,912` B = 288 KB VRAM，0.000ms CPU/帧）。
pub(crate) const BREATHING_VEIL_FRAMES: usize = 32;
pub(crate) const BREATHING_VEIL_WIDTH: u32 = 96;
pub(crate) const BREATHING_VEIL_HEIGHT: u32 = 24;
const BREATHING_VEIL_CYCLE_SECS: f64 = 24.0;
const BREATHING_VEIL_MAX_ALPHA: f64 = 0.46;

/// 路由彗尾 12 档渐细合批桶数（描边 `1.80px -> 0.50px` + 平滑二次透明度衰减）。
pub(crate) const COMET_TAIL_BUCKETS: usize = 12;

type StringCallback = Rc<dyn Fn(&str, &mut Window, &mut App)>;
type HoverAgentCallback = Rc<dyn Fn(Option<&str>, &mut Window, &mut App)>;
type PoseCallback = Rc<dyn Fn(CameraPose, &mut Window, &mut App)>;

/// 天体仪交互事件（供父视图通过 `cx.subscribe` 订阅）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrreryHeroEvent {
    /// 点击模型密钥池行星（用于跳转模型页并打开该供应商详情抽屉）。
    PoolClicked(String),
    /// 点击西侧子午弧上的 Agent 像素节点。
    AgentClicked(String),
    /// 悬停进入或离开西侧子午弧上的 Agent 像素节点。
    AgentHovered(Option<String>),
    /// 点击 II/III 环上的工具星点。
    ToolClicked(String),
    /// 点击展开态左下角真实调用记录行（携带 `request_id`，用于打开请求记录抽屉并展开该条）。
    CallRecordClicked(String),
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

/// 带 16 阶 Alpha 量化与 LRU 淘汰的画布文字排版缓存（避免淡入淡出时清空热标签）。
struct ShapedTextCache {
    entries: HashMap<TextCacheKey, (u64, ShapedLine)>,
    access_seq: u64,
}

impl Default for ShapedTextCache {
    fn default() -> Self {
        Self {
            entries: HashMap::with_capacity(128),
            access_seq: 0,
        }
    }
}

impl ShapedTextCache {
    fn get_or_insert_with(
        &mut self,
        key: TextCacheKey,
        build: impl FnOnce() -> ShapedLine,
    ) -> &ShapedLine {
        self.access_seq = self.access_seq.wrapping_add(1);
        let seq = self.access_seq;
        if let Some((last_used, _)) = self.entries.get_mut(&key) {
            *last_used = seq;
            return &self
                .entries
                .get(&key)
                .expect("cached shaped line present")
                .1;
        }
        if self.entries.len() >= MAX_TEXT_CACHE_ENTRIES {
            self.evict_oldest_quarter();
        }
        let shaped = build();
        self.entries.insert(key.clone(), (seq, shaped));
        &self
            .entries
            .get(&key)
            .expect("just inserted shaped line in cache")
            .1
    }

    fn evict_oldest_quarter(&mut self) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        let mut stamps: Vec<u64> = self.entries.values().map(|(ts, _)| *ts).collect();
        let drop_n = (count / 4).max(1);
        let (_, pivot, _) = stamps.select_nth_unstable(drop_n - 1);
        let cutoff = *pivot;
        self.entries.retain(|_, (ts, _)| *ts > cutoff);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// 离屏 2× Retina 天体仪静态底图缓存键（仅视口尺寸、姿态桶、主题、缩放或实面色变化时重建；稳态 100% 命中）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BackdropCacheKey {
    width_px: i32,
    height_px: i32,
    morph_bucket: i32,
    is_dark: bool,
    scale_hundredths: i32,
    slab_rgba_bits: u32,
}

/// 预烘焙的 2× Retina 离屏静态底图缓存（封装平滑逐像素椭圆视场 + ~5000 颗引力透镜点阵 + 176px/132px 零切缝半色调底板）。
#[derive(Default)]
struct CachedBackdropImage {
    key: Option<BackdropCacheKey>,
    image: Option<Arc<RenderImage>>,
    rebuild_count: usize,
}

/// 32 帧预烘焙宇宙呼吸光罩缓存键（仅随主题重建，稳态与姿态动画 0 重建）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BreathingVeilCacheKey {
    is_dark: bool,
}

/// 32 帧 `96×24` 宇宙呼吸光罩缓存（288 KB VRAM，主题切换经 `window.drop_image` 释放旧纹理）。
#[derive(Default)]
struct CachedBreathingVeil {
    key: Option<BreathingVeilCacheKey>,
    image: Option<Arc<RenderImage>>,
    rebuild_count: usize,
}

/// 展开态左下角可点击调用日志行的局部命中矩形（画布局部像素坐标系）。
#[derive(Debug, Clone, PartialEq)]
struct CallRowHitRegion {
    request_id: String,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

/// 在 `prepaint` / `paint` 与鼠标命中之间共享的轻量帧缓存（复用点阵布局、离屏底图、呼吸光罩与排版缓存）。
struct CanvasSharedState {
    dot_grid: CachedBaseDotGrid,
    backdrop: CachedBackdropImage,
    breathing_veil: CachedBreathingVeil,
    text_cache: ShapedTextCache,
    ripple_visit_marks: Vec<u32>,
    ripple_visit_gen: u32,
    last_frame_dot_quads: usize,
    last_frame_dynamic_quads: usize,
    last_bounds: Bounds<Pixels>,
    last_hit_regions: Vec<HitRegion>,
    last_hovered_target: Option<HitTarget>,
    last_call_hit_regions: Vec<CallRowHitRegion>,
    last_hovered_call_id: Option<String>,
    last_viewport_width: f64,
}

impl Default for CanvasSharedState {
    fn default() -> Self {
        Self {
            dot_grid: CachedBaseDotGrid::default(),
            backdrop: CachedBackdropImage::default(),
            breathing_veil: CachedBreathingVeil::default(),
            text_cache: ShapedTextCache::default(),
            ripple_visit_marks: Vec::new(),
            ripple_visit_gen: 0,
            last_frame_dot_quads: 0,
            last_frame_dynamic_quads: 0,
            last_bounds: Bounds::default(),
            last_hit_regions: Vec::new(),
            last_hovered_target: None,
            last_call_hit_regions: Vec::new(),
            last_hovered_call_id: None,
            last_viewport_width: 1200.0,
        }
    }
}

struct OrreryPrepaint {
    hitbox: Hitbox,
    frame: OrreryFrame,
    ripples: Vec<DirectionalRipple>,
    scale_factor: f64,
    orbit_time_secs: f64,
    reduced_motion: bool,
}

struct GaugeSnapshot {
    formatted_tps: String,
    vernier_ratio: Option<f64>,
    tip_is_live: bool,
    is_degraded: bool,
    ttft_ms: Option<u64>,
    key_counts: Option<(usize, usize)>,
    morph_m: f64,
    labels_opacity: f64,
    recent_calls: Vec<OrreryCallRecord>,
    hovered_target: Option<HitTarget>,
    hovered_call_id: Option<String>,
}

/// 天体仪 Hero GPUI 视图实体（`Entity<OrreryHeroView>`）。
pub struct OrreryHeroView {
    simulation: OrrerySimulation,
    tps_spring: VernierSpring,
    base_tps: f64,
    preview_tps: Option<f64>,
    preview_ttft: Option<u32>,
    canvas_hover_preview_tps: Option<f64>,
    canvas_hover_preview_ttft: Option<Option<u32>>,
    agent_metas: HashMap<String, AgentOrreryMeta>,
    tps_scale_max: f64,
    ttft_ms: Option<u64>,
    key_counts: Option<(usize, usize)>,
    recent_calls: Vec<OrreryCallRecord>,
    last_scene_input: Option<OrrerySceneInput>,
    hovered_target: Option<HitTarget>,
    hovered_call_id: Option<String>,
    hover_changed_at: Option<Instant>,
    last_interaction_at: Option<Instant>,
    reduced_motion_override: Option<bool>,
    window_active: bool,
    activation_subscription: Option<Subscription>,
    last_frame_instant: Option<Instant>,
    ema_frame_dt_secs: f64,
    frame_scheduled: bool,
    cruise_skip_next: bool,
    shared: Rc<RefCell<CanvasSharedState>>,
    on_pool_click: Option<StringCallback>,
    on_agent_click: Option<StringCallback>,
    on_agent_hover: Option<HoverAgentCallback>,
    on_tool_click: Option<StringCallback>,
    on_call_record_click: Option<StringCallback>,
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
            preview_ttft: None,
            canvas_hover_preview_tps: None,
            canvas_hover_preview_ttft: None,
            agent_metas: HashMap::new(),
            tps_scale_max: DEFAULT_TPS_SCALE_MAX,
            ttft_ms: None,
            key_counts: None,
            recent_calls: Vec::new(),
            last_scene_input: None,
            hovered_target: None,
            hovered_call_id: None,
            hover_changed_at: None,
            last_interaction_at: None,
            reduced_motion_override: override_flag,
            window_active: true,
            activation_subscription: None,
            last_frame_instant: None,
            ema_frame_dt_secs: 1.0 / 60.0,
            frame_scheduled: false,
            cruise_skip_next: false,
            shared: Rc::new(RefCell::new(CanvasSharedState::default())),
            on_pool_click: None,
            on_agent_click: None,
            on_agent_hover: None,
            on_tool_click: None,
            on_call_record_click: None,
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

    /// 构造阶段绑定悬停西侧 Agent 节点回调（进入传 `Some(agent_id)`，离开传 `None`）。
    #[must_use]
    pub fn on_agent_hover(
        mut self,
        handler: impl Fn(Option<&str>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_agent_hover = Some(Rc::new(handler));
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

    /// 构造阶段绑定点击展开态左下角调用记录行回调（传入 `request_id`）。
    #[must_use]
    pub fn on_call_record_click(
        mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_call_record_click = Some(Rc::new(handler));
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

    /// 运行期替换悬停 Agent 回调。
    pub fn set_on_agent_hover(
        &mut self,
        handler: impl Fn(Option<&str>, &mut Window, &mut App) + 'static,
    ) {
        self.on_agent_hover = Some(Rc::new(handler));
    }

    /// 运行期替换点击调用记录行回调。
    pub fn set_on_call_record_click(
        &mut self,
        handler: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) {
        self.on_call_record_click = Some(Rc::new(handler));
    }

    /// 运行期替换姿态切换回调。
    pub fn set_on_pose_change(
        &mut self,
        handler: impl Fn(CameraPose, &mut Window, &mut App) + 'static,
    ) {
        self.on_pose_change = Some(Rc::new(handler));
    }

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

    fn apply_effective_reduced_motion(&mut self, reduced_motion: bool) {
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

    fn should_animate(&self) -> bool {
        if self.simulation.reduced_motion() {
            self.needs_high_rate_frame()
        } else {
            true
        }
    }

    fn advance_wall_clock(&mut self) {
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
    fn schedule_vsync_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn handle_hit_click(&mut self, target: HitTarget, window: &mut Window, cx: &mut Context<Self>) {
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

    fn handle_call_record_click(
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

    fn set_hovered_call_id(&mut self, next: Option<String>, cx: &mut Context<Self>) {
        if self.hovered_call_id == next {
            return;
        }
        self.hovered_call_id = next.clone();
        self.shared.borrow_mut().last_hovered_call_id = next;
        self.hover_changed_at = Some(Instant::now());
        self.record_interaction();
        cx.notify();
    }

    fn set_hovered_target(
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

impl Render for OrreryHeroView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 首次渲染时订阅窗口激活/失焦事件，确保失焦立刻 0 FPS 休眠、回焦瞬间无缝唤醒
        if self.activation_subscription.is_none() {
            self.activation_subscription =
                Some(cx.observe_window_activation(window, |this, window, cx| {
                    let active = window.is_window_active();
                    if this.window_active != active {
                        this.window_active = active;
                        this.last_frame_instant = None;
                        this.cruise_skip_next = false;
                        if active && this.should_animate() {
                            cx.notify();
                        }
                    }
                }));
        }
        self.window_active = window.is_window_active();

        let effective_rm = self
            .reduced_motion_override
            .unwrap_or_else(|| cx.reduce_motion());
        self.apply_effective_reduced_motion(effective_rm);
        self.advance_wall_clock();

        if self.window_active && self.should_animate() {
            self.schedule_vsync_frame(window, cx);
        } else {
            self.cruise_skip_next = false;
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
                let mode = zp_mode(cx);
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

                let (frame, ripples, orbit_time_secs, reduced_motion) = {
                    let view = entity.read(cx);
                    let orbit_time_secs = view.simulation.orbit_time_secs();
                    let reduced_motion = view.simulation.reduced_motion();
                    let frame = view.simulation.project_frame(width, scale_factor);
                    let ripples = view.simulation.ripples().to_vec();
                    let mut state = shared_prepaint.borrow_mut();
                    state.last_bounds = bounds;
                    state.last_viewport_width = width;
                    state.last_hit_regions.clone_from(&frame.hit_regions);
                    state.dot_grid.ensure_synced(
                        width,
                        frame.morph_m,
                        orbit_time_secs,
                        mode.is_dark(),
                        scale_factor,
                    );
                    (frame, ripples, orbit_time_secs, reduced_motion)
                };

                OrreryPrepaint {
                    hitbox,
                    frame,
                    ripples,
                    scale_factor,
                    orbit_time_secs,
                    reduced_motion,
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
                        let has_reading = has_tps_reading(&view.tps_spring);
                        let tip_is_live = has_reading
                            && (view.tps_spring.target() > 0.0
                                || !view.tps_spring.is_settled()
                                || view.simulation.active_route_count() > 0);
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
                        let ttft_ms = view.effective_ttft_ms();
                        GaugeSnapshot {
                            formatted_tps: format_tps_readout(&view.tps_spring),
                            vernier_ratio: has_reading.then(|| {
                                view.tps_spring.normalized_ratio(0.0, effective_max, false)
                            }),
                            tip_is_live,
                            is_degraded,
                            ttft_ms,
                            key_counts: view.key_counts.or(derived_keys),
                            morph_m: prepaint.frame.morph_m,
                            labels_opacity: prepaint.frame.labels_opacity,
                            recent_calls: view.recent_calls.clone(),
                            hovered_target: view.hovered_target.clone(),
                            hovered_call_id: view.hovered_call_id.clone(),
                        }
                    };

                    let mut state_guard = shared_paint.borrow_mut();
                    let state = &mut *state_guard;

                    // 1. 预烘焙 2× Retina 离屏底图（逐像素平滑椭圆视场 + ~5000 引力透镜点阵 + 176px/132px 零切缝半色调底板）：
                    //    稳态每帧仅 1 次 `window.paint_image`（< 0.05ms GPU），0 `paint_quad`、0 `paint_path`！
                    paint_prebaked_backdrop(
                        bounds,
                        &mut state.backdrop,
                        &state.dot_grid,
                        prepaint.frame.plate_x,
                        prepaint.frame.morph_m,
                        prepaint.scale_factor,
                        mode.is_dark(),
                        &palette,
                        &tokens.colors,
                        window,
                    );

                    // 1b. 32 帧预烘焙 `96×24` 宇宙呼吸光罩（288 KB VRAM，0.000ms CPU/帧，0 点阵 quad，0 稳态重建）：
                    //     仅展开态（morph_m <= 0.5）且非 reduced_motion 下绘制，彻底避开操作态左侧实面底板。
                    if !prepaint.reduced_motion && prepaint.frame.morph_m <= 0.5 {
                        paint_breathing_veil(
                            bounds,
                            &mut state.breathing_veil,
                            prepaint.orbit_time_secs,
                            mode.is_dark(),
                            &palette,
                            window,
                        );
                    }

                    // 2. 活跃涟漪与在途星点邻近尾迹局部包围盒叠加层（无涟漪与路由时直接返回，发射 0 个点阵 quad！）
                    let dot_quads = paint_ripple_dot_overlay(
                        bounds,
                        &state.dot_grid,
                        &mut state.ripple_visit_marks,
                        &mut state.ripple_visit_gen,
                        &prepaint.ripples,
                        &prepaint.frame.routes,
                        prepaint.frame.morph_m,
                        prepaint.scale_factor,
                        &palette,
                        &tokens.colors,
                        window,
                    );
                    state.last_frame_dot_quads = dot_quads;
                    let mut dynamic_quads = dot_quads;

                    // 3. 三环后半段（depth < 0：三维倾角合批弧 + 6 桶合批刻度 + 精简粒子带）
                    dynamic_quads += paint_rings_half(
                        bounds,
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

                    // 5. 水平入口与出口导管曲线（悬停/选中 Agent → Core → 连接密钥池脊梁线醒目）
                    paint_conduits(
                        bounds.origin,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        mode,
                        &tokens.colors,
                        window,
                    );

                    // 6. ZenPie 4-Path 折面点云核心（2 暗面 + 2 实面 + 对角高光带 + :3625 端口读数）
                    dynamic_quads += paint_core_point_cloud(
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

                    // 7. 三环前半段（depth >= 0）与合批纪元对齐线
                    dynamic_quads += paint_rings_half(
                        bounds,
                        &prepaint.frame,
                        mode,
                        &tokens.colors,
                        true,
                        window,
                    );
                    paint_alignments(bounds.origin, &prepaint.frame, mode, &tokens.colors, window);

                    // 8. 外环工具星点与渐细衍射星芒（II / III 环黄金角 + 克制微星闪烁 + 字形轮廓标签防碰撞）
                    paint_tools(
                        bounds,
                        &prepaint.frame.tools,
                        &prepaint.frame,
                        gauge.hovered_target.as_ref(),
                        &gauge.recent_calls,
                        prepaint.orbit_time_secs,
                        prepaint.reduced_motion,
                        mode,
                        &palette,
                        &tokens,
                        &fonts,
                        prepaint.scale_factor,
                        &mut state.text_cache,
                        window,
                        cx,
                    );

                    // 9. I 环模型密钥池（无描边 3D 相位宝石球体 + 前后深度排序 1.5px 卫星 + 字形轮廓标签）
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

                    // 10. 西侧子午弧 Agent 方形像素与字形轮廓标签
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

                    // 11. 在途连续请求路由（虚线转移螺线 + 12 档纤细彗尾 + 微星闪烁十字核，零径向光斑）
                    paint_routes(
                        bounds.origin,
                        &prepaint.frame.routes,
                        prepaint.orbit_time_secs,
                        prepaint.reduced_motion,
                        mode.is_dark(),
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
                        &mut state.last_call_hit_regions,
                        window,
                        cx,
                    );
                    dynamic_quads += prepaint.frame.tools.len()
                        + prepaint
                            .frame
                            .pools
                            .iter()
                            .map(|p| p.satellites.len())
                            .sum::<usize>()
                        + prepaint.frame.agents.len()
                        + VERNIER_TICK_COUNT;
                    state.last_frame_dynamic_quads = dynamic_quads;
                    drop(state_guard);

                    // 13. 节流指针悬停与点击分发（仅在命中目标变化时通知视图重绘，空白移动零重绘）
                    let hitbox_move = prepaint.hitbox.clone();
                    let shared_move = shared_paint.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if !phase.bubble() {
                            return;
                        }
                        let mut state = shared_move.borrow_mut();
                        let (hit, call_hit) = if hitbox_move.is_hovered(window) {
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            let call_hit = hit_test_call_rows(&state.last_call_hit_regions, local);
                            let target_hit = if call_hit.is_some() {
                                None
                            } else {
                                hit_test_regions(&state.last_hit_regions, local)
                            };
                            (target_hit, call_hit)
                        } else {
                            (None, None)
                        };
                        let target_changed = state.last_hovered_target != hit;
                        let call_changed = state.last_hovered_call_id != call_hit;
                        if !target_changed && !call_changed {
                            return;
                        }
                        if target_changed {
                            state.last_hovered_target = hit.clone();
                        }
                        if call_changed {
                            state.last_hovered_call_id = call_hit.clone();
                        }
                        drop(state);
                        let _ = weak_for_move.update(cx, |this, cx| {
                            if target_changed {
                                this.set_hovered_target(hit, window, cx);
                            }
                            if call_changed {
                                this.set_hovered_call_id(call_hit, cx);
                            }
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
                        let (call_hit, target_hit) = {
                            let state = shared_click.borrow();
                            let local = Vec2::new(
                                f64::from(event.position.x - state.last_bounds.origin.x),
                                f64::from(event.position.y - state.last_bounds.origin.y),
                            );
                            let call_hit = hit_test_call_rows(&state.last_call_hit_regions, local);
                            let target_hit = if call_hit.is_some() {
                                None
                            } else {
                                hit_test_regions(&state.last_hit_regions, local)
                            };
                            (call_hit, target_hit)
                        };
                        if let Some(request_id) = call_hit {
                            let _ = weak_for_click.update(cx, |this, cx| {
                                this.handle_call_record_click(request_id, window, cx);
                            });
                            cx.stop_propagation();
                        } else if let Some(target) = target_hit {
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

        let morph_m = self.simulation.morph_m();
        let toggle_tip = match pose {
            CameraPose::Expanded => "收起天体仪",
            CameraPose::Operational => "展开天体仪",
        };
        let chevron_canvas = canvas(
            |_bounds, _window, _cx| {},
            move |bounds, (), window, _cx| {
                let center = Vec2::new(
                    f64::from(bounds.origin.x) + f64::from(bounds.size.width) * 0.5,
                    f64::from(bounds.origin.y) + f64::from(bounds.size.height) * 0.5,
                );
                let angle = pose_chevron_angle_rad(morph_m);
                let [p0, p1, p2] = rotated_chevron_points(center, angle);
                let mut builder = PathBuilder::stroke(px(1.5));
                builder.move_to(point(px(p0.x as f32), px(p0.y as f32)));
                builder.line_to(point(px(p1.x as f32), px(p1.y as f32)));
                builder.line_to(point(px(p2.x as f32), px(p2.y as f32)));
                if let Ok(path) = builder.build() {
                    let color = window.text_style().color;
                    window.paint_path(path, color);
                }
            },
        )
        .size(px(14.0));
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
            // 姿态切换按钮：按 DESIGN.md:440 对齐 4px 网格，严格 28×28px，锚定于右下角（right = 12px, bottom = 12px）
            .child(
                div()
                    .id("orrery-pose-toggle-slot")
                    .test_support()
                    .absolute()
                    .right(px(12.0))
                    .bottom(px(12.0))
                    .occlude()
                    .child(
                        div()
                            .id("orrery-pose-toggle")
                            .test_support()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(28.0))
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
                            .child(chevron_canvas),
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

#[cfg(test)]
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

fn hit_test_call_rows(regions: &[CallRowHitRegion], pt: Vec2) -> Option<String> {
    regions
        .iter()
        .find(|r| pt.x >= r.x0 && pt.x <= r.x1 && pt.y >= r.y0 && pt.y <= r.y1)
        .map(|r| r.request_id.clone())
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

#[inline]
fn sanitize_non_negative_tps(tps: f64) -> f64 {
    if tps.is_finite() && tps > 0.0 {
        tps
    } else {
        0.0
    }
}

/// 判定当前游标是否承载有效 TPS 读数（与 HTML 原型 `zenpie-orrery.html:2950-2953` 一致：
/// 读数 `<= 0` 且处于静止或目标 `<= 0` 时返回 `false`，显示 `'—'` 且零刻度点亮）。
#[inline]
pub(crate) fn has_tps_reading(spring: &VernierSpring) -> bool {
    let display = spring.display_value();
    !(display <= 0.0 && (spring.is_settled() || spring.target() <= 0.0))
}

/// 格式化 TPS 主读数：
/// - `<= 0.0`（空载/未接管 Agent 如 `dsh`）：显示 `'—'`（与 HTML 原型一致）；
/// - `>= 1_000_000`（或四舍五入达 1000.0K）：紧凑 `1.0M` 格式；
/// - `>= 10_000`：紧凑 `10.0K` / `999.9K` 格式，绝不撑破 176px 实面；
/// - `>= 1_000`：千分位逗号 `1,234`；
/// - `< 1_000`：整数或一位小数。
pub(crate) fn format_tps_readout(spring: &VernierSpring) -> String {
    if !has_tps_reading(spring) {
        return "—".to_owned();
    }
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

/// 格式化调用日志第 4 列耗时：`< 10_000ms` 显示 `XXms`，`>= 10_000ms` 转为紧凑秒（`12.5s`、`30.0s`），永不截断数字。
pub(crate) fn format_call_latency(latency_ms: u64) -> String {
    if latency_ms >= 10_000 {
        format!("{:.1}s", (latency_ms as f64) / 1000.0)
    } else {
        format!("{latency_ms}ms")
    }
}

/// 格式化 KPI 首字延迟读数：`< 10_000ms` 显示 `XXms`，`>= 10_000ms` 显示紧凑 `XX.Xs`（遵循 DESIGN.md 数值单位紧贴规范）。
pub(crate) fn format_ttft_readout(ttft_ms: u64) -> String {
    if ttft_ms >= 10_000 {
        format!("{:.1}s", (ttft_ms as f64) / 1000.0)
    } else {
        format!("{ttft_ms}ms")
    }
}

/// 精简调用日志第 3 列模型标识：剥离常见供应商路径前缀（`anthropic/`、`openai/` 等）、
/// 冗余家族前缀（`claude-`）及尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250219`），
/// 优先通过消除重复信息释放宽度，最后才回退省略号截断。
pub(crate) fn compact_call_target_label(raw: &str, is_tool: bool) -> String {
    let trimmed = raw.trim();
    if is_tool || trimmed.is_empty() {
        return trimmed.to_owned();
    }

    // 1. 剥离任意 `vendor/` 路径前缀（例如 `anthropic/`、`openai/`、`openrouter/anthropic/`）
    let mut s = match trimmed.rsplit_once('/') {
        Some((_, tail)) if !tail.is_empty() => tail,
        _ => trimmed,
    };

    // 2. 剥离冗余 `claude-` 前缀（对齐 hero-light.png 的 `opus-4-6` / `sonnet-4-6`），
    //    先校验 UTF-8 字符边界，避免多字节中文/Emoji 模型名触发切片 panic
    if s.len() > 7 && s.is_char_boundary(7) && s[..7].eq_ignore_ascii_case("claude-") {
        s = &s[7..];
    }

    // 3. 剥离尾部日期后缀：`-YYYYMMDD`、`@YYYYMMDD` 或 `-YYYY-MM-DD`
    s = strip_trailing_model_date(s);

    if s.is_empty() {
        trimmed.to_owned()
    } else {
        s.to_owned()
    }
}

fn strip_trailing_model_date(s: &str) -> &str {
    let bytes = s.as_bytes();
    // `-YYYY-MM-DD` (11 bytes)
    if bytes.len() > 11 {
        let cut = bytes.len() - 11;
        let tail = &bytes[cut..];
        if s.is_char_boundary(cut)
            && tail[0] == b'-'
            && tail[1..5].iter().all(u8::is_ascii_digit)
            && tail[5] == b'-'
            && tail[6..8].iter().all(u8::is_ascii_digit)
            && tail[8] == b'-'
            && tail[9..11].iter().all(u8::is_ascii_digit)
            && &tail[1..3] == b"20"
        {
            return &s[..cut];
        }
    }
    // `-YYYYMMDD` or `@YYYYMMDD` (9 bytes)
    if bytes.len() > 9 {
        let cut = bytes.len() - 9;
        let tail = &bytes[cut..];
        if s.is_char_boundary(cut)
            && (tail[0] == b'-' || tail[0] == b'@')
            && tail[1..9].iter().all(u8::is_ascii_digit)
            && &tail[1..3] == b"20"
        {
            return &s[..cut];
        }
    }
    s
}

/// 根据归一化比例计算 24 格游标的尖端刻度索引；无有效读数（`None`）时返回 `None`（零点亮）。
#[inline]
pub(crate) fn vernier_tip_index(ratio: Option<f64>) -> Option<usize> {
    let ratio = ratio?;
    if !ratio.is_finite() {
        return None;
    }
    let max_ix = VERNIER_TICK_COUNT.saturating_sub(1);
    let clamped = ratio.clamp(0.0, 1.0);
    Some(((clamped * (max_ix as f64)).round() as usize).min(max_ix))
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

/// 计算姿态切换折展箭头的连续旋转角（弧度）：展开态 `m = 0` 为 `0`（向上），操作态 `m = 1` 为 `π`（向下）。
#[inline]
pub(crate) fn pose_chevron_angle_rad(morph_m: f64) -> f64 {
    if !morph_m.is_finite() {
        return 0.0;
    }
    morph_m.clamp(0.0, 1.0) * PI
}

/// 生成绕 `center` 连续旋转 `angle_rad` 的 2 段折展箭头顶点 `[左翼, 顶点, 右翼]`（适配 `14×14px` 画布、`1.5px` 描边）。
#[inline]
pub(crate) fn rotated_chevron_points(center: Vec2, angle_rad: f64) -> [Vec2; 3] {
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let base = [
        Vec2::new(-3.5, 1.75),
        Vec2::new(0.0, -1.75),
        Vec2::new(3.5, 1.75),
    ];
    base.map(|p| {
        Vec2::new(
            center.x + p.x * cos_a - p.y * sin_a,
            center.y + p.x * sin_a + p.y * cos_a,
        )
    })
}

/// 在给定局部坐标处采样精确的椭圆视场底色（供 `textHalo` 无痕擦除背衬使用）。
fn sample_backdrop_color(bounds: Bounds<Pixels>, palette: &OrreryPalette, local_pos: Vec2) -> Hsla {
    let w = f64::from(bounds.size.width).max(1.0);
    let h = f64::from(bounds.size.height).max(1.0);
    rgba_to_hsla(palette.sample_backdrop_rgba_uv(local_pos.x / w, local_pos.y / h))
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

/// 将 sRGB `[r, g, b, a]` 打包为 GPUI `RenderImage` 所需的直通 Alpha BGRA `[b, g, r, a]` 字节序。
///
/// 经对照 `gpui-pre-0.3.16/src/assets.rs:42`（"A cached and processed image, in BGRA format"）、
/// `gpui-pre-0.3.16/src/platform.rs:3562-3567`（`pixel.swap(0, 2)`）与
/// `gpui-pre-apple-0.3.16/src/metal_atlas.rs:308`（`MTLPixelFormat::BGRA8Unorm` + 直通 Alpha 混合）核实，
/// 确保浅色/深色主题离屏渲染 100% 像素级准确。
#[inline]
pub(crate) const fn pack_rgba_to_gpui_bgra(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [b, g, r, a]
}

#[inline]
fn hsla_to_rgb_u8(c: Hsla) -> [u8; 3] {
    let rgba: Rgba = c.into();
    [
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

#[inline]
fn rgb_u8_bits(rgb: [u8; 3]) -> u32 {
    (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2])
}

/// 将 100% 不透明矩形 `[x0, y0, x1, y1]` 直接盖印到 BGRA 离屏缓冲（用于实面底板与半色调过渡方格）。
#[inline]
fn stamp_opaque_rect_bgra(
    buf: &mut [u8],
    w_dev: usize,
    h_dev: usize,
    rect: [i32; 4],
    bgra: [u8; 4],
) {
    let min_x = rect[0].clamp(0, w_dev as i32) as usize;
    let min_y = rect[1].clamp(0, h_dev as i32) as usize;
    let max_x = rect[2].clamp(0, w_dev as i32) as usize;
    let max_y = rect[3].clamp(0, h_dev as i32) as usize;
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    for y in min_y..max_y {
        let row_start = y * w_dev;
        for x in min_x..max_x {
            let off = (row_start + x) * 4;
            buf[off..off + 4].copy_from_slice(&bgra);
        }
    }
}

/// 将半透明点阵方点 `[x0, y0, x1, y1]` 以精确直通 Alpha-Over 混合进不透明 BGRA 离屏缓冲（2× Retina 像素锐利）。
#[inline]
fn blend_rect_bgra(
    buf: &mut [u8],
    w_dev: usize,
    h_dev: usize,
    rect: [i32; 4],
    src_bgr: [f32; 3],
    alpha: f32,
) {
    let min_x = rect[0].clamp(0, w_dev as i32) as usize;
    let min_y = rect[1].clamp(0, h_dev as i32) as usize;
    let max_x = rect[2].clamp(0, w_dev as i32) as usize;
    let max_y = rect[3].clamp(0, h_dev as i32) as usize;
    if min_x >= max_x || min_y >= max_y || alpha <= 0.001 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv_a = 1.0 - a;
    let sb = src_bgr[0] * a;
    let sg = src_bgr[1] * a;
    let sr = src_bgr[2] * a;
    for y in min_y..max_y {
        let row_start = y * w_dev;
        for x in min_x..max_x {
            let off = (row_start + x) * 4;
            buf[off] = (sb + f32::from(buf[off]) * inv_a).round() as u8;
            buf[off + 1] = (sg + f32::from(buf[off + 1]) * inv_a).round() as u8;
            buf[off + 2] = (sr + f32::from(buf[off + 2]) * inv_a).round() as u8;
            buf[off + 3] = 255;
        }
    }
}

/// 离屏预烘焙完整 2× Retina 天体仪静态背景（单张 `Arc<RenderImage>`，直通 BGRA 格式）：
/// 1. 逐像素平滑径向椭圆视场渐变（彻底消除 10 层离散贝塞尔阶梯感，且每帧 0 `paint_path`）；
/// 2. 全部 ~5,000 颗引力透镜 10px 测量点阵（确定性 CMB 颗粒，2× Retina 像素锐利）；
/// 3. 100% 不透明 `176px` 实面底板 + `132px` 零切缝半色调过渡带。
#[allow(clippy::too_many_arguments)]
pub(crate) fn bake_backdrop_render_image(
    width_px: f64,
    height_px: f64,
    scale_factor: f64,
    palette: &OrreryPalette,
    slab_rgb: [u8; 3],
    dot_grid: &CachedBaseDotGrid,
    plate_x: f64,
    morph_m: f64,
) -> Arc<RenderImage> {
    let w_logical = width_px.max(1.0);
    let h_logical = height_px.max(1.0);
    let bake_scale = scale_factor.clamp(1.0, 2.0);
    let w_dev = ((w_logical * bake_scale).round() as u32).clamp(1, MAX_BACKDROP_TEX_WIDTH) as usize;
    let h_dev =
        ((h_logical * bake_scale).round() as u32).clamp(1, MAX_BACKDROP_TEX_HEIGHT) as usize;
    let sx = (w_dev as f64) / w_logical;
    let sy = (h_dev as f64) / h_logical;

    let mut raw = vec![0u8; w_dev * h_dev * 4];

    // Pass 1: 逐像素平滑径向椭圆视场渐变（预计算 nx² / ny²，内层零除法）
    let cx = w_logical * f64::from(palette.backdrop_center_x_ratio);
    let cy = h_logical * 0.50;
    let inv_rx = 1.0 / (w_logical * f64::from(palette.backdrop_ellipse_width_ratio)).max(1.0);
    let inv_ry = 1.0 / (h_logical * f64::from(palette.backdrop_ellipse_height_ratio)).max(1.0);
    let mid_stop = palette.backdrop_mid_stop.clamp(0.1, 0.9);
    let inv_mid = 1.0 / mid_stop;
    let inv_tail = 1.0 / (1.0 - mid_stop);

    let c0_r = palette.backdrop_center.r * 255.0;
    let c0_g = palette.backdrop_center.g * 255.0;
    let c0_b = palette.backdrop_center.b * 255.0;
    let c1_r = palette.backdrop_mid.r * 255.0;
    let c1_g = palette.backdrop_mid.g * 255.0;
    let c1_b = palette.backdrop_mid.b * 255.0;
    let c2_r = palette.backdrop_edge.r * 255.0;
    let c2_g = palette.backdrop_edge.g * 255.0;
    let c2_b = palette.backdrop_edge.b * 255.0;

    let mut nx_sq = Vec::with_capacity(w_dev);
    for x in 0..w_dev {
        let lx = (x as f64 + 0.5) / sx;
        let nx = ((lx - cx) * inv_rx) as f32;
        nx_sq.push(nx * nx);
    }
    let mut ny_sq = Vec::with_capacity(h_dev);
    for y in 0..h_dev {
        let ly = (y as f64 + 0.5) / sy;
        let ny = ((ly - cy) * inv_ry) as f32;
        ny_sq.push(ny * ny);
    }

    for (y, &ny2) in ny_sq.iter().enumerate() {
        let row_off = y * w_dev * 4;
        for (x, &nx2) in nx_sq.iter().enumerate() {
            let r_norm = (nx2 + ny2).sqrt().min(1.0);
            let (r, g, b) = if r_norm <= mid_stop {
                let t = r_norm * inv_mid;
                (
                    c0_r + (c1_r - c0_r) * t,
                    c0_g + (c1_g - c0_g) * t,
                    c0_b + (c1_b - c0_b) * t,
                )
            } else {
                let t = (r_norm - mid_stop) * inv_tail;
                (
                    c1_r + (c2_r - c1_r) * t,
                    c1_g + (c2_g - c1_g) * t,
                    c1_b + (c2_b - c1_b) * t,
                )
            };
            let px_bytes = pack_rgba_to_gpui_bgra(
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
                255,
            );
            let off = row_off + x * 4;
            raw[off..off + 4].copy_from_slice(&px_bytes);
        }
    }

    // Pass 2: 将全部 ~5,000 颗引力透镜点阵与零切缝半色调方格直接烘焙进同一离屏底图
    let dot_r = (palette.grid_dot.r * 255.0).clamp(0.0, 255.0);
    let dot_g = (palette.grid_dot.g * 255.0).clamp(0.0, 255.0);
    let dot_b = (palette.grid_dot.b * 255.0).clamp(0.0, 255.0);
    let slab_bgra = pack_rgba_to_gpui_bgra(slab_rgb[0], slab_rgb[1], slab_rgb[2], 255);
    let max_paint_y = if morph_m > 0.99 {
        HERO_HEIGHT_OPERATIONAL_PX as f32
    } else {
        h_logical as f32 + 5.0
    };

    for dot in &dot_grid.dots {
        if dot.grid_y > max_paint_y {
            continue;
        }
        let u = dot.halftone_coverage;
        if u > 0.001 {
            if f64::from(dot.grid_x) + 5.0 <= plate_x {
                continue;
            }
            if dot.halftone_side_px >= 0.25 {
                let cx_dev = f64::from(dot.grid_x) * sx;
                let cy_dev = f64::from(dot.grid_y) * sy;
                let half_w = f64::from(dot.halftone_side_px) * 0.5 * sx;
                let half_h = f64::from(dot.halftone_side_px) * 0.5 * sy;
                let x0 = (cx_dev - half_w).round() as i32;
                let y0 = (cy_dev - half_h).round() as i32;
                let x1 = ((cx_dev + half_w).round() as i32).max(x0 + 1);
                let y1 = ((cy_dev + half_h).round() as i32).max(y0 + 1);
                stamp_opaque_rect_bgra(&mut raw, w_dev, h_dev, [x0, y0, x1, y1], slab_bgra);
            }
            if u > 0.92 {
                continue;
            }
        }
        if dot.base_alpha < 0.015 {
            continue;
        }
        let cx_dev = f64::from(dot.lensed_x) * sx;
        let cy_dev = f64::from(dot.lensed_y) * sy;
        let side_w = (f64::from(dot.base_size_px) * sx).round().max(1.0) as i32;
        let side_h = (f64::from(dot.base_size_px) * sy).round().max(1.0) as i32;
        let x0 = (cx_dev - f64::from(side_w) * 0.5).round() as i32;
        let y0 = (cy_dev - f64::from(side_h) * 0.5).round() as i32;
        blend_rect_bgra(
            &mut raw,
            w_dev,
            h_dev,
            [x0, y0, x0 + side_w, y0 + side_h],
            [dot_b, dot_g, dot_r],
            dot.base_alpha,
        );
    }

    // Pass 3: 100% 不透明实面底板（plate_x > 0 时平滑滑入，精确裁齐右边界）
    if plate_x > 0.0 {
        let slab_right = (plate_x.min(w_logical) * sx).round() as i32;
        stamp_opaque_rect_bgra(
            &mut raw,
            w_dev,
            h_dev,
            [0, 0, slab_right, h_dev as i32],
            slab_bgra,
        );
    }

    let rgba_img = RgbaImage::from_raw(w_dev as u32, h_dev as u32, raw)
        .expect("backdrop BGRA buffer size matches w_dev * h_dev * 4");
    Arc::new(RenderImage::new(vec![Frame::new(rgba_img)]))
}

/// Layer 0+1: 绘制预烘焙 2× Retina 离屏静态底图（每帧仅 1 次 `window.paint_image`，稳态 0 重建、0 quad、0 path）。
#[allow(clippy::too_many_arguments)]
fn paint_prebaked_backdrop(
    bounds: Bounds<Pixels>,
    cache: &mut CachedBackdropImage,
    dot_grid: &CachedBaseDotGrid,
    plate_x: f64,
    morph_m: f64,
    scale_factor: f64,
    is_dark: bool,
    palette: &OrreryPalette,
    colors: &ColorTokens,
    window: &mut Window,
) {
    let w = f64::from(bounds.size.width);
    let h = f64::from(bounds.size.height);
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    let slab_rgb = hsla_to_rgb_u8(colors.slab);
    let morph_bucket = if morph_m <= 0.005 {
        0
    } else if morph_m >= 0.995 {
        100
    } else {
        (morph_m.clamp(0.0, 1.0) * 100.0).round() as i32
    };
    let key = BackdropCacheKey {
        width_px: w.round() as i32,
        height_px: h.round() as i32,
        morph_bucket,
        is_dark,
        scale_hundredths: (scale_factor.clamp(1.0, 2.0) * 100.0).round() as i32,
        slab_rgba_bits: rgb_u8_bits(slab_rgb),
    };

    let image = if cache.key == Some(key)
        && let Some(existing) = cache.image.as_ref()
    {
        existing.clone()
    } else {
        let baked = bake_backdrop_render_image(
            w,
            h,
            scale_factor,
            palette,
            slab_rgb,
            dot_grid,
            plate_x,
            morph_m,
        );
        if let Some(old_img) = cache.image.replace(baked.clone()) {
            let _ = window.drop_image(old_img);
        }
        cache.key = Some(key);
        cache.rebuild_count += 1;
        baked
    };

    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
}

/// 根据轨道仿真时间计算 32 帧宇宙呼吸光罩的当前帧号（24s 无缝周期循环）。
#[inline]
pub(crate) fn breathing_veil_frame_index(orbit_time_secs: f64) -> usize {
    if !orbit_time_secs.is_finite() {
        return 0;
    }
    (((orbit_time_secs / BREATHING_VEIL_CYCLE_SECS).rem_euclid(1.0)
        * (BREATHING_VEIL_FRAMES as f64)) as usize)
        % BREATHING_VEIL_FRAMES
}

/// 预烘焙 32 帧 `96×24` 无缝周期宇宙呼吸光罩（单张 `Arc<RenderImage>`，288 KB VRAM，0.000ms CPU/帧）：
///
/// 每帧按精确径向大气色 `G(u, v)` 与平滑周期 2D 波场调制透明度 `a ∈ [0, 0.46]`，
/// 使 ~5,000 颗 2× Retina 底图点阵随宇宙潮汐呼吸起伏，同时空白背景满足 `mix(G, G, a) == G` 零接缝。
pub(crate) fn bake_breathing_veil_render_image(palette: &OrreryPalette) -> Arc<RenderImage> {
    let w = BREATHING_VEIL_WIDTH as usize;
    let h = BREATHING_VEIL_HEIGHT as usize;
    let inv_w = 1.0 / (w as f64);
    let inv_h = 1.0 / (h as f64);

    // 预计算每个纹素的归一化坐标与精确大气 RGB，避免 32 帧重复开方插值
    let mut u_coords = Vec::with_capacity(w);
    for tx in 0..w {
        u_coords.push((tx as f64 + 0.5) * inv_w);
    }
    let mut v_coords = Vec::with_capacity(h);
    for ty in 0..h {
        v_coords.push((ty as f64 + 0.5) * inv_h);
    }
    let mut base_rgb = Vec::with_capacity(w * h);
    for &v in &v_coords {
        for &u in &u_coords {
            base_rgb.push(palette.sample_backdrop_rgb_u8_uv(u, v));
        }
    }

    let mut frames = Vec::with_capacity(BREATHING_VEIL_FRAMES);
    for k in 0..BREATHING_VEIL_FRAMES {
        let phi = TAU * (k as f64) / (BREATHING_VEIL_FRAMES as f64);
        let mut raw = vec![0u8; w * h * 4];
        for (ty, &v) in v_coords.iter().enumerate() {
            let cos_v7 = (v * 7.0 - phi).cos();
            let sin_v9 = (v * 9.0 + phi).sin();
            let row_base = ty * w;
            for (tx, &u) in u_coords.iter().enumerate() {
                let wave = 0.5
                    + 0.5
                        * (0.58 * (u * 14.0 + phi).sin() * cos_v7
                            + 0.42 * (u * 10.0 - phi).cos() * sin_v9);
                let alpha = (wave.clamp(0.0, 1.0) * BREATHING_VEIL_MAX_ALPHA)
                    .clamp(0.0, BREATHING_VEIL_MAX_ALPHA);
                let a_u8 = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                let rgb = base_rgb[row_base + tx];
                let px_bytes = pack_rgba_to_gpui_bgra(rgb[0], rgb[1], rgb[2], a_u8);
                let off = (row_base + tx) * 4;
                raw[off..off + 4].copy_from_slice(&px_bytes);
            }
        }
        let rgba_img = RgbaImage::from_raw(BREATHING_VEIL_WIDTH, BREATHING_VEIL_HEIGHT, raw)
            .expect("breathing veil BGRA buffer matches 96 * 24 * 4");
        frames.push(Frame::new(rgba_img));
    }

    Arc::new(RenderImage::new(frames))
}

/// Layer 1a: 绘制 32 帧预烘焙宇宙呼吸光罩（单次 `window.paint_image`，稳态 0 重建、0 点阵 quad）。
fn paint_breathing_veil(
    bounds: Bounds<Pixels>,
    cache: &mut CachedBreathingVeil,
    orbit_time_secs: f64,
    is_dark: bool,
    palette: &OrreryPalette,
    window: &mut Window,
) {
    if f64::from(bounds.size.width) <= 1.0 || f64::from(bounds.size.height) <= 1.0 {
        return;
    }

    let key = BreathingVeilCacheKey { is_dark };
    let image = if cache.key == Some(key)
        && let Some(existing) = cache.image.as_ref()
    {
        existing.clone()
    } else {
        let baked = bake_breathing_veil_render_image(palette);
        if let Some(old_img) = cache.image.replace(baked.clone()) {
            let _ = window.drop_image(old_img);
        }
        cache.key = Some(key);
        cache.rebuild_count += 1;
        baked
    };

    let frame_index = breathing_veil_frame_index(orbit_time_secs);
    let _ = window.paint_image(
        bounds,
        bounds,
        Corners::default(),
        image,
        frame_index,
        false,
    );
}

/// 计算 12 档路由彗尾各桶的纤细描边宽度（尾部 `0.50px` 平滑递增至头部 `1.80px`，对齐 HTML 原型轻盈质感）。
#[inline]
pub(crate) fn comet_tail_bucket_width(bucket_ix: usize) -> f32 {
    let ix = bucket_ix.min(COMET_TAIL_BUCKETS - 1);
    let frac = (ix as f32) / ((COMET_TAIL_BUCKETS - 1) as f32);
    0.50 + (1.80 - 0.50) * frac.powf(1.15)
}

/// Layer 1b: 仅在活跃涟漪与在途星点尾迹的紧凑包围盒内叠加局部扰动点阵；
/// 无活跃涟漪与路由时直接返回 `0`（静默帧发射 **0** 个点阵 quad！）。
#[allow(clippy::too_many_arguments)]
fn paint_ripple_dot_overlay(
    bounds: Bounds<Pixels>,
    dot_grid: &CachedBaseDotGrid,
    visit_marks: &mut Vec<u32>,
    visit_gen: &mut u32,
    ripples: &[DirectionalRipple],
    routes: &[ProjectedRoute],
    morph_m: f64,
    scale_factor: f64,
    palette: &OrreryPalette,
    colors: &ColorTokens,
    window: &mut Window,
) -> usize {
    let has_active_wake = routes.iter().any(|r| !r.head_inside_core);
    if (ripples.is_empty() && !has_active_wake) || dot_grid.cols == 0 || dot_grid.rows == 0 {
        return 0;
    }

    let base_dot = rgba_to_hsla(palette.grid_dot);
    let base_alpha = palette.grid_dot.a;
    let origin = bounds.origin;
    let max_paint_y = if morph_m > 0.99 {
        HERO_HEIGHT_OPERATIONAL_PX as f32
    } else {
        f32::from(bounds.size.height) + 5.0
    };

    let total_cells = dot_grid.cols * dot_grid.rows;
    if visit_marks.len() < total_cells {
        visit_marks.resize(total_cells, 0);
    }
    *visit_gen = visit_gen.wrapping_add(1);
    if *visit_gen == 0 {
        visit_marks.fill(0);
        *visit_gen = 1;
    }
    let gen_tag = *visit_gen;
    let max_col = dot_grid.cols - 1;
    let max_row = dot_grid.rows - 1;
    let mut emitted_quads = 0usize;

    // 汇总需要扫描的局部扰动圆（涟漪 + 在途路由头 20px 尾迹）
    let mut influence_circles: Vec<(Vec2, f64)> = Vec::with_capacity(ripples.len() + routes.len());
    for active_ripple in ripples {
        let reach = active_ripple.max_influence_radius();
        if reach > 0.5 {
            influence_circles.push((active_ripple.origin, reach));
        }
    }
    for route in routes {
        if !route.head_inside_core {
            influence_circles.push((route.head_position, 20.0));
        }
    }

    for (center, reach) in influence_circles {
        let min_x = center.x - reach;
        let max_x = center.x + reach;
        let min_y = center.y - reach;
        let max_y = center.y + reach;

        let col_start = ((min_x - dot_grid.ox) / DOT_GRID_SPACING_PX)
            .floor()
            .max(0.0) as usize;
        let col_end = (((max_x - dot_grid.ox) / DOT_GRID_SPACING_PX)
            .ceil()
            .max(0.0) as usize)
            .min(max_col);
        let row_start = ((min_y - dot_grid.oy) / DOT_GRID_SPACING_PX)
            .floor()
            .max(0.0) as usize;
        let row_end = (((max_y - dot_grid.oy) / DOT_GRID_SPACING_PX)
            .ceil()
            .max(0.0) as usize)
            .min(max_row);

        if col_start > col_end || row_start > row_end {
            continue;
        }

        for row in row_start..=row_end {
            let row_offset = row * dot_grid.cols;
            for col in col_start..=col_end {
                let cell_idx = row_offset + col;
                if visit_marks[cell_idx] == gen_tag {
                    continue;
                }
                visit_marks[cell_idx] = gen_tag;

                let Some(dot) = dot_grid.dot_at(col, row) else {
                    continue;
                };
                if dot.grid_y > max_paint_y || dot.halftone_coverage > 0.92 {
                    continue;
                }

                let base_pos = Vec2::new(f64::from(dot.grid_x), f64::from(dot.grid_y));
                let mut disp = Vec2::default();
                let mut ripple_boost = 0.0_f64;
                let mut best_ripple_energy = 0.0_f64;
                let mut tint = NodeStatus::Neutral;
                for ripple in ripples {
                    let (r_disp, r_energy) = ripple.sample_at(base_pos);
                    if r_energy > 1e-4 {
                        disp = disp + r_disp;
                        ripple_boost += r_energy;
                        if ripple.status != NodeStatus::Neutral && r_energy > best_ripple_energy {
                            best_ripple_energy = r_energy;
                            tint = ripple.status;
                        }
                    }
                }
                // 在途星点邻近点阵微亮尾迹（对齐 HTML 原型 `wakes`：d < 20px 时柔和轻推并微亮附近宇宙点阵）
                for route in routes {
                    if route.head_inside_core {
                        continue;
                    }
                    let wx = base_pos.x - route.head_position.x;
                    let wy = base_pos.y - route.head_position.y;
                    let d2 = wx * wx + wy * wy;
                    if d2 < 400.0 {
                        let d = d2.sqrt().max(1.0);
                        let dim_w = if route.phase == crate::orrery::RoutePhase::SpiralToTool
                            && !route.head_front
                        {
                            0.5
                        } else {
                            1.0
                        };
                        let e = (1.0 - d / 20.0).powi(2) * dim_w * 0.42;
                        disp.x += (wx / d) * e * 1.8;
                        disp.y += (wy / d) * e * 1.8;
                        ripple_boost += e;
                        if route.status != NodeStatus::Neutral && e > best_ripple_energy {
                            best_ripple_energy = e;
                            tint = route.status;
                        }
                    }
                }
                if ripple_boost <= 1e-4 {
                    continue;
                }

                let fade_out = (1.0 - dot.halftone_coverage).clamp(0.0, 1.0);
                let core_a = dot.core_alpha;
                let color = match tint {
                    NodeStatus::Neutral => {
                        let boosted = (dot.base_alpha
                            + base_alpha * (ripple_boost as f32) * 1.55 * core_a * fade_out)
                            .clamp(0.0, 0.72);
                        base_dot.alpha(boosted)
                    }
                    status => {
                        let s_color = status_color(status, colors, base_dot);
                        let ripple_alpha = ((base_alpha * 1.25
                            + (ripple_boost as f32 * 1.40 * core_a).max(0.0) * 0.36)
                            * fade_out)
                            .clamp(0.0, 0.68);
                        s_color.alpha(ripple_alpha)
                    }
                };
                if color.a < 0.015 {
                    continue;
                }
                let side = if ripple_boost > 0.40 {
                    2.0_f64
                } else if ripple_boost > 0.16 {
                    f64::from(dot.base_size_px).max(1.5)
                } else {
                    f64::from(dot.base_size_px)
                };
                let pos = Vec2::new(
                    snap_to_device_pixel(f64::from(dot.lensed_x) + disp.x, scale_factor),
                    snap_to_device_pixel(f64::from(dot.lensed_y) + disp.y, scale_factor),
                );
                let rect = square_bounds_centered(origin, pos, side);
                window.paint_quad(fill(rect, color));
                emitted_quads += 1;
            }
        }
    }

    emitted_quads
}

/// 按前后深度（`front_half == false` 为核心后方，`true` 为核心前方）绘制三维倾角三环、6 桶合批精密刻度与精简粒子带。
///
/// 返回本半球绘制的粒子 quad 数量（供稳态原语预算校验）。
fn paint_rings_half(
    bounds: Bounds<Pixels>,
    frame: &OrreryFrame,
    mode: ThemeMode,
    colors: &ColorTokens,
    front_half: bool,
    window: &mut Window,
) -> usize {
    let origin = bounds.origin;
    let fade_ops = (1.0 - 0.68 * frame.morph_m) as f32;
    let light_k = light_weight_boost(mode);
    let tick_ops = (1.0 - frame.morph_m).clamp(0.0, 1.0) as f32;
    let mut emitted_quads = 0usize;

    // 6 档刻度合批桶（单半球最多 6 次 paint_path，双半球合计 ≤ 12 次，替代 ~121 次逐条提交）：
    // 0..=2: minor (0.7px) 低/中/高景深；3..=4: major (1.0px) 低/高景深；5: epoch (1.2px)
    const TICK_STROKE_WIDTHS: [f32; TICK_DEPTH_BUCKETS] = [0.7, 0.7, 0.7, 1.0, 1.0, 1.2];
    let mut tick_buckets: [(PathBuilder, usize, f32, f32); TICK_DEPTH_BUCKETS] =
        std::array::from_fn(|ix| (PathBuilder::stroke(px(TICK_STROKE_WIDTHS[ix])), 0, 0.0, 0.0));

    for ring in &frame.rings {
        if ring.draw_progress <= 1e-3 {
            continue;
        }
        if ring.has_stroke {
            paint_stroked_ring_half(
                origin, frame, ring, front_half, fade_ops, light_k, colors.ink, window,
            );
        } else {
            emitted_quads += paint_ring_ii_particles_half(
                bounds, frame, ring, front_half, light_k, colors.ink, window,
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

            let bucket_ix = if tick.is_epoch {
                5
            } else if tick.is_major {
                if front_half && facing >= 0.50 { 4 } else { 3 }
            } else if !front_half || facing < 0.35 {
                0
            } else if facing < 0.70 {
                1
            } else {
                2
            };

            let (builder, count, alpha_sum, alpha_max) = &mut tick_buckets[bucket_ix];
            builder.move_to(to_window_pt(origin, tick.inner_point));
            builder.line_to(to_window_pt(origin, tick.outer_point));
            *count += 1;
            *alpha_sum += alpha;
            *alpha_max = alpha_max.max(alpha);
        }
    }

    for (ix, (builder, count, alpha_sum, alpha_max)) in tick_buckets.into_iter().enumerate() {
        if count == 0 {
            continue;
        }
        let bucket_alpha = if ix == 5 {
            alpha_max
        } else {
            alpha_sum / (count as f32)
        };
        if bucket_alpha >= 0.01
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, colors.ink.alpha(bucket_alpha.clamp(0.0, 0.95)));
        }
    }
    emitted_quads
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
    bounds: Bounds<Pixels>,
    frame: &OrreryFrame,
    ring: &RingSnapshot,
    front_half: bool,
    light_k: f32,
    ink: Hsla,
    window: &mut Window,
) -> usize {
    let origin = bounds.origin;
    let max_x = f64::from(bounds.size.width) + 2.0;
    let max_y = f64::from(bounds.size.height) + 2.0;
    let min_x = frame.plate_x.max(-2.0);
    let belt_fade = ((1.0 - 0.7 * frame.morph_m) * ring.draw_progress) as f32;
    if belt_fade <= 0.01 {
        return 0;
    }
    let mut emitted = 0usize;
    for particle in &ring.particles {
        if (particle.depth >= 0.0) != front_half {
            continue;
        }
        if particle.position.x < min_x
            || particle.position.x > max_x
            || particle.position.y < -2.0
            || particle.position.y > max_y
        {
            continue;
        }
        let facing = particle.depth as f32;
        let al = if particle.depth >= 0.0 {
            0.15 + 0.28 * facing
        } else {
            // 后半球按二次景深平滑衰减并跳过不可见微粒（alpha < 0.03），保持前景粒子带锐利且稳态总 quad 远低于 900
            let back = (1.0 + facing).clamp(0.0, 1.0);
            0.045 * back * back
        };
        let alpha = (al * belt_fade * light_k).clamp(0.0, 0.85);
        if alpha < 0.03 {
            continue;
        }
        let rect = square_bounds_centered(origin, particle.position, particle.size.as_px());
        window.paint_quad(fill(rect, ink.alpha(alpha)));
        emitted += 1;
    }
    emitted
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

/// 纪元刻度经度差 ≤ 3° 时沿该经线绘制 4 档合批柔隐核心对齐线（展开态可见，最多 4 次 `paint_path`）。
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
    const ALIGN_ALPHA_BUCKETS: usize = 4;
    let light_k = light_weight_boost(mode);
    let morph_fade = (1.0 - 2.0 * frame.morph_m).clamp(0.0, 1.0) as f32;
    let segments = 24usize;

    let mut buckets: [(PathBuilder, usize, f32); ALIGN_ALPHA_BUCKETS] =
        std::array::from_fn(|_| (PathBuilder::stroke(px(0.8)), 0, 0.0));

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
                    let b_ix = ((fade_ends * (ALIGN_ALPHA_BUCKETS as f32)).floor() as usize)
                        .min(ALIGN_ALPHA_BUCKETS - 1);
                    let (builder, count, alpha_sum) = &mut buckets[b_ix];
                    builder.move_to(to_window_pt(origin, p0));
                    builder.line_to(to_window_pt(origin, pt));
                    *count += 1;
                    *alpha_sum += alpha;
                }
            }
            prev = Some(pt);
        }
    }

    for (builder, count, alpha_sum) in buckets {
        if count == 0 {
            continue;
        }
        let avg_alpha = (alpha_sum / (count as f32)).clamp(0.0, 0.85);
        if avg_alpha >= 0.008
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, colors.ink.alpha(avg_alpha));
        }
    }
}

/// 导管视觉层级：悬停（优先）或选中 Agent → Core → 活跃 Pool 脊梁线（1.3px, 0.86 alpha `ink`）；其余隐退；冲突虚线 `err`。
fn paint_conduits(
    origin: Point<Pixels>,
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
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

    let hovered_agent_id = match hovered {
        Some(HitTarget::Agent(id))
            if frame.agents.iter().any(|a| a.id == *id && a.opacity > 0.01) =>
        {
            Some(id.as_str())
        }
        _ => None,
    };
    let is_agent_focused = |agent: &ProjectedAgent| match hovered_agent_id {
        Some(hid) => agent.id == hid,
        None => agent.selected,
    };

    // 先画非聚焦 Agent 导管，再画聚焦 Agent 导管压顶，保证主脊梁清晰无遮挡
    for pass_focused in [false, true] {
        for agent in &frame.agents {
            let focused = is_agent_focused(agent);
            if focused != pass_focused || agent.opacity <= 0.01 {
                continue;
            }
            let vis = (agent.opacity as f32 * intro).clamp(0.0, 1.0);
            let (col, alpha, width, dash) = if focused {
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
///
/// 返回绘制的核心点云 quad 数量（供稳态原语预算校验）。
#[allow(clippy::too_many_arguments)]
fn paint_core_point_cloud(
    bounds: Bounds<Pixels>,
    frame: &OrreryFrame,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) -> usize {
    let origin = bounds.origin;
    let colors = &tokens.colors;
    let mut emitted = 0usize;
    for pt in &frame.core_points {
        if pt.alpha <= 0.03 {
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
        emitted += 1;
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
    emitted
}

/// Layer 10: 绘制在途请求路由（虚线 `[1, 4]` 转移螺线 + 12 档纤细 420ms 彗尾 + 微星闪烁十字核，零径向光斑）。
#[allow(clippy::too_many_arguments)]
fn paint_routes(
    origin: Point<Pixels>,
    routes: &[ProjectedRoute],
    orbit_time_secs: f64,
    reduced_motion: bool,
    is_dark: bool,
    colors: &ColorTokens,
    scale_factor: f64,
    window: &mut Window,
) {
    if routes.is_empty() {
        return;
    }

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

        // 2. 22 段 420ms 彗尾（12 档纤细平滑渐细合批：`1.80px -> 0.50px` 描边 + 二次衰减）
        if route.trail.len() >= 2 {
            let mut tail_buckets: [(PathBuilder, usize, f32); COMET_TAIL_BUCKETS] =
                std::array::from_fn(|ix| {
                    (PathBuilder::stroke(px(comet_tail_bucket_width(ix))), 0, 0.0)
                });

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
                let seg_alpha = (r * r * 0.76 * vis).clamp(0.02, 0.80);
                let b_ix = ((r * (COMET_TAIL_BUCKETS as f32)).floor() as usize)
                    .min(COMET_TAIL_BUCKETS - 1);
                let (builder, count, alpha_sum) = &mut tail_buckets[b_ix];
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                *count += 1;
                *alpha_sum += seg_alpha;
            }

            for (builder, count, alpha_sum) in tail_buckets {
                if count == 0 {
                    continue;
                }
                let avg_alpha = (alpha_sum / (count as f32)).clamp(0.02, 0.80);
                if let Ok(path) = builder.build() {
                    window.paint_path(path, route_color.alpha(avg_alpha));
                }
            }
        }

        // 3. 微星闪烁核（对齐 HTML 原型无径向光斑原则：纤细十字微芒 + 3.5px 柔芯 + 2px 锐利星核；穿越核心内部时隐藏）
        if !route.head_inside_core {
            let is_back_spiral =
                route.phase == crate::orrery::RoutePhase::SpiralToTool && !route.head_front;
            let dim = if is_back_spiral { 0.55_f32 } else { 1.0_f32 };
            let twinkle = if reduced_motion {
                1.0_f32
            } else {
                0.76 + 0.24 * ((orbit_time_secs * 11.0 + (route.id as f64) * 1.7).sin() as f32)
            };
            let snapped = Vec2::new(
                snap_to_device_pixel(route.head_position.x, scale_factor),
                snap_to_device_pixel(route.head_position.y, scale_factor),
            );

            // 细锐 4 向十字星芒（随 twinkle 轻微呼吸，像移动中的微星而非大号绿灯）
            let arm = 3.2 + 1.6 * f64::from(twinkle);
            let mut sparkle = PathBuilder::stroke(px(0.75));
            sparkle.move_to(to_window_pt(origin, Vec2::new(snapped.x - arm, snapped.y)));
            sparkle.line_to(to_window_pt(origin, Vec2::new(snapped.x + arm, snapped.y)));
            sparkle.move_to(to_window_pt(origin, Vec2::new(snapped.x, snapped.y - arm)));
            sparkle.line_to(to_window_pt(origin, Vec2::new(snapped.x, snapped.y + arm)));
            if let Ok(path) = sparkle.build() {
                window.paint_path(
                    path,
                    route_color.alpha((0.48 * twinkle * dim).clamp(0.0, 0.85)),
                );
            }

            let outer_rect = square_bounds_centered(origin, snapped, 3.5);
            window.paint_quad(fill(
                outer_rect,
                route_color.alpha((0.34 * twinkle * dim).clamp(0.0, 0.70)),
            ));
            let nucleus_col = if is_dark {
                Hsla::white().alpha((0.95 * dim).clamp(0.0, 1.0))
            } else {
                colors.ink.alpha((0.92 * dim).clamp(0.0, 1.0))
            };
            let nucleus_rect = square_bounds_centered(origin, snapped, 2.0);
            window.paint_quad(fill(nucleus_rect, nucleus_col));
        }
    }
}

type LabelRect = (f64, f64, f64, f64);

struct ToolLabelPlacement {
    on_right: bool,
    text_x: f64,
    max_w: f64,
    bounds_rect: LabelRect,
}

/// 轻量轴对齐矩形碰撞检测，避免外环活跃工具标签与相邻节点或 HUD 重叠。
#[inline]
fn rects_overlap(a: LabelRect, b: LabelRect) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

/// 选出展开态上最多一个“静默高亮/最近活跃”的外环工具，返回 `(tool_id, is_recent_call)`。
fn pick_featured_tool_id<'a>(
    tools: &'a [ProjectedTool],
    recent_calls: &[OrreryCallRecord],
) -> Option<(&'a str, bool)> {
    // 1. 优先匹配最近调用日志中的真实工具调用（例如 `context7`，与 hero-light.png 对齐）
    for rec in recent_calls {
        if !rec.is_tool {
            continue;
        }
        let target = rec.pool_label.as_ref();
        if let Some(tool) = tools.iter().find(|t| {
            t.opacity > 0.25
                && (t.id.eq_ignore_ascii_case(target) || t.label.eq_ignore_ascii_case(target))
        }) {
            return Some((tool.id.as_str(), true));
        }
    }

    // 2. 否则挑选一个最醒目的 Ring III 外环工具（优先前半球，回退到 Ring II）
    tools
        .iter()
        .filter(|t| t.opacity > 0.25 && t.ring == RingId::RingIII)
        .max_by(|a, b| a.depth.total_cmp(&b.depth))
        .or_else(|| {
            tools
                .iter()
                .filter(|t| t.opacity > 0.25)
                .max_by(|a, b| a.depth.total_cmp(&b.depth))
        })
        .map(|t| (t.id.as_str(), false))
}

/// Layer 7: 绘制 II / III 环黄金角工具星点、细锐渐细衍射星芒（零径向光斑）与防重叠字形轮廓名称标签。
#[allow(clippy::too_many_arguments)]
fn paint_tools(
    bounds: Bounds<Pixels>,
    tools: &[ProjectedTool],
    frame: &OrreryFrame,
    hovered: Option<&HitTarget>,
    recent_calls: &[OrreryCallRecord],
    orbit_time_secs: f64,
    reduced_motion: bool,
    mode: ThemeMode,
    palette: &OrreryPalette,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    scale_factor: f64,
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) {
    let fade = ((1.0 - frame.morph_m).powi(2) * frame.labels_opacity) as f32;
    if fade < 0.02 {
        return;
    }
    let origin = bounds.origin;
    let viewport_width = f64::from(bounds.size.width).max(320.0);
    let hero_h = f64::from(bounds.size.height).max(86.0);
    let star_color = rgba_to_hsla(palette.star);
    let light_k = light_weight_boost(mode);

    let featured = if frame.morph_m < 0.5 {
        pick_featured_tool_id(tools, recent_calls)
    } else {
        None
    };

    // 预登记核心、HUD、Agent 与密钥池标签占据区，确保外环工具标签不压字
    let mut occupied: Vec<LabelRect> =
        Vec::with_capacity(frame.agents.len() + frame.pools.len() + 6);
    // 左上 TPS HUD + 左下调用日志
    occupied.push((0.0, 0.0, 212.0, 140.0));
    occupied.push((0.0, (hero_h - 92.0).max(0.0), 324.0, hero_h));
    // 核心点云及 `:3625` 端口读数
    occupied.push((
        frame.center.x - 44.0,
        frame.center.y - 36.0,
        frame.center.x + 44.0,
        frame.center.y + 52.0,
    ));
    for p in &frame.pools {
        if p.opacity > 0.1 {
            occupied.push((
                p.position.x - 10.0,
                p.position.y - 12.0,
                p.position.x + 144.0,
                p.position.y + 12.0,
            ));
        }
    }
    for a in &frame.agents {
        if a.opacity > 0.1 {
            occupied.push((
                a.position.x - 124.0,
                a.position.y - 12.0,
                a.position.x + 10.0,
                a.position.y + 12.0,
            ));
        }
    }

    for (tool_ix, tool) in tools.iter().enumerate() {
        if tool.opacity <= 0.01 {
            continue;
        }
        let is_hovered = matches!(hovered, Some(HitTarget::Tool(id)) if id == &tool.id);
        let (is_featured, is_recent_call) = match featured {
            Some((fid, recent)) if fid == tool.id => (true, recent),
            _ => (false, false),
        };
        let op = tool.opacity as f32;
        let facing = tool.depth as f32;
        let base_a = if tool.depth >= 0.0 {
            0.38 + 0.28 * facing
        } else {
            0.18
        };
        // 极克制的夜空微星闪烁（独立相位 ±12%，开启减少动态效果时恒定 1.0）
        let star_twinkle = if reduced_motion {
            1.0_f32
        } else {
            0.88 + 0.12 * ((orbit_time_secs * 2.6 + (tool_ix as f64) * 2.399_963).sin() as f32)
        };
        let rest_color = if is_hovered {
            tokens.colors.ink.alpha((op * fade).clamp(0.0, 1.0))
        } else if is_featured && is_recent_call {
            star_color.alpha((0.76 * star_twinkle * fade * op).clamp(0.0, 1.0))
        } else {
            tokens
                .colors
                .ink
                .alpha((base_a * star_twinkle * fade * op * light_k).clamp(0.04, 0.85))
        };
        let dot_side = 2.0;
        let dot_rect = square_bounds_centered(origin, tool.position, dot_side);
        window.paint_quad(fill(dot_rect, rest_color));

        // 若为最近调用的活跃工具且星芒已收束，保留克制的细十字微星点（对齐 hero-light.png `+ context7`）
        if is_featured && is_recent_call && tool.starburst_intensity <= 0.01 {
            let c = tool.position;
            let arm = 2.5 + 0.4 * f64::from(star_twinkle);
            let mut cross = PathBuilder::stroke(px(0.75));
            cross.move_to(to_window_pt(origin, Vec2::new(c.x - arm, c.y)));
            cross.line_to(to_window_pt(origin, Vec2::new(c.x + arm, c.y)));
            cross.move_to(to_window_pt(origin, Vec2::new(c.x, c.y - arm)));
            cross.line_to(to_window_pt(origin, Vec2::new(c.x, c.y + arm)));
            if let Ok(path) = cross.build() {
                window.paint_path(
                    path,
                    star_color.alpha((0.52 * star_twinkle * fade * op).clamp(0.0, 0.80)),
                );
            }
        }

        // 调用星芒：1:1 对齐 HTML 原型 `drawStars`（零径向光斑，仅 4 向渐细衍射十字芒线 + 45° 短斜芒 + 2.5px 中心星核）
        if tool.starburst_intensity > 0.01 {
            let bloom = tool.starburst_intensity as f32;
            let ray_len = 15.0 * f64::from(bloom) + 3.0;
            let c = tool.position;
            let taper_steps = 5usize;

            for seg in 0..taper_steps {
                let t0 = (seg as f64) / (taper_steps as f64);
                let t1 = ((seg + 1) as f64) / (taper_steps as f64);
                let mid = 0.5 * (t0 + t1);
                let seg_alpha = (0.95 * bloom * (1.0 - mid as f32).powf(1.5) * op).clamp(0.0, 1.0);
                let seg_w = (1.0 - 0.65 * mid as f32).max(0.35);
                if seg_alpha < 0.01 {
                    continue;
                }
                let mut b = PathBuilder::stroke(px(seg_w));
                for (ux, uy) in [(1.0_f64, 0.0_f64), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    b.move_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t0, c.y + uy * ray_len * t0),
                    ));
                    b.line_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t1, c.y + uy * ray_len * t1),
                    ));
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, star_color.alpha(seg_alpha));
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
                window.paint_path(path, star_color.alpha((0.50 * bloom * op).clamp(0.0, 0.85)));
            }

            let core_rect = square_bounds_centered(origin, c, 2.5);
            window.paint_quad(fill(
                core_rect,
                star_color.alpha((bloom + 0.2).min(1.0) * op),
            ));
        }

        // 展开态下展示悬停、星芒绽放或最活跃外环工具的 textHalo 名称（碰撞避让相邻标签）
        let show_label =
            (is_hovered || tool.starburst_intensity > 0.20 || is_featured) && frame.morph_m < 0.5;
        if show_label {
            let text_alpha = if is_hovered {
                (op * fade).clamp(0.0, 1.0)
            } else if tool.starburst_intensity > 0.20 {
                (tool.starburst_intensity as f32 * op * fade).clamp(0.0, 1.0)
            } else if is_recent_call {
                (0.84 * op * fade).clamp(0.0, 1.0)
            } else {
                (0.68 * op * fade).clamp(0.0, 1.0)
            };
            let label_color = if tool.starburst_intensity > 0.20 || is_recent_call {
                tokens.colors.live_fg.alpha(text_alpha)
            } else if is_hovered {
                tokens.colors.ink.alpha(text_alpha)
            } else {
                tokens.colors.ink_3.alpha(text_alpha)
            };

            let default_right = tool.position.x >= frame.center.x;
            let text_y = tool.position.y - 7.0;
            let est_w = measure_cached_text_width(
                text_cache,
                &tool.label,
                140.0,
                fonts.mono.clone(),
                1,
                tokens.typography.label.size_px,
                FontWeight::MEDIUM,
                label_color,
                scale_factor,
                window,
            );

            let candidate_sides = [default_right, !default_right];
            let mut chosen: Option<ToolLabelPlacement> = None;
            for on_right in candidate_sides {
                let text_x = tool.position.x + if on_right { 12.0 } else { -12.0 };
                let max_w = if on_right {
                    (viewport_width - 24.0 - text_x).min(140.0)
                } else {
                    (text_x - 24.0).min(140.0)
                };
                if max_w < 24.0 || text_y < 12.0 || text_y > hero_h - 18.0 {
                    continue;
                }
                let drawn_w = est_w.min(max_w);
                let bounds_rect = if on_right {
                    (
                        text_x - 4.0,
                        text_y - 2.0,
                        text_x + drawn_w + 4.0,
                        text_y + 16.0,
                    )
                } else {
                    (
                        text_x - drawn_w - 4.0,
                        text_y - 2.0,
                        text_x + 4.0,
                        text_y + 16.0,
                    )
                };
                let collides = occupied.iter().any(|o| rects_overlap(*o, bounds_rect));
                if !collides || is_hovered {
                    chosen = Some(ToolLabelPlacement {
                        on_right,
                        text_x,
                        max_w,
                        bounds_rect,
                    });
                    break;
                }
            }

            if let Some(placed) = chosen {
                occupied.push(placed.bounds_rect);
                paint_text_with_halo(
                    bounds,
                    palette,
                    text_cache,
                    Vec2::new(placed.text_x, text_y),
                    &tool.label,
                    placed.max_w,
                    fonts.mono.clone(),
                    1,
                    tokens.typography.label.size_px,
                    FontWeight::MEDIUM,
                    label_color,
                    if placed.on_right {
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
    text_cache: &mut ShapedTextCache,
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

        // 3. 密钥池名称与 `可用/总数` 读数（文字统一采用 WCAG AA `*-fg` 状态色，全部配 textHalo 擦除背衬）
        if frame.labels_opacity > 0.05 {
            let title_color = match pool.status {
                NodeStatus::Warn => c.warn_fg.alpha(la),
                NodeStatus::Err => c.err_fg.alpha(la),
                NodeStatus::Live => c.live_fg.alpha(la),
                NodeStatus::Neutral => {
                    if is_lit {
                        c.ink.alpha(la)
                    } else {
                        c.ink_3.alpha(la)
                    }
                }
            };
            let count_color = match pool.status {
                NodeStatus::Warn => c.warn_fg.alpha(la),
                NodeStatus::Err => c.err_fg.alpha(la),
                _ => {
                    if is_lit {
                        c.ink_2.alpha(la)
                    } else {
                        c.ink_4.alpha(la)
                    }
                }
            };

            let font_px = 12.0 - 1.0 * (m as f32);
            let lx = pool.position.x + (20.0 + (12.0 - 20.0) * m);
            let text_y = pool.position.y - f64::from(font_px) * 0.62;
            // 右下角 28×28 切换按钮在 bottom=12, right=12，若处于底部重叠区则留出 48px 右边界
            let hero_h = f64::from(bounds.size.height);
            let right_limit = if text_y > hero_h - 48.0 {
                viewport_width - 48.0
            } else {
                viewport_width - 24.0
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

/// 判断西侧子午弧上某个 Agent 标签是否应该绘制：
/// - 展开态（`morph_m <= 0.5`）：绘制全部可见 Agent 标签；
/// - 86px 操作态（`morph_m > 0.5`）：仅绘制当前悬停的 Agent（若有）或当前选中的 Agent，
///   保留全部方点交互命中区与悬停切换，杜绝 86px 高度下多行 emoji/变音符标签纵向叠字。
#[inline]
pub(crate) fn should_render_west_agent_label(
    morph_m: f64,
    is_selected: bool,
    is_hovered: bool,
    any_agent_hovered: bool,
) -> bool {
    if morph_m > 0.5 {
        if any_agent_hovered {
            is_hovered
        } else {
            is_selected
        }
    } else {
        true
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
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) {
    let c = &tokens.colors;
    let origin = bounds.origin;
    let m = frame.morph_m;
    let any_agent_hovered = matches!(hovered, Some(HitTarget::Agent(_)));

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

        // Agent 名称标签（右对齐在方点左侧，不压入 176px 实面底板，带 textHalo，状态文字使用 WCAG AA `err_fg`）
        if frame.labels_opacity > 0.05
            && should_render_west_agent_label(m, agent.selected, is_hovered, any_agent_hovered)
        {
            let label_color = if is_err {
                c.err_fg.alpha(la)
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
///
/// 全部偏移严格对齐 4px 网格（`24 / 16 / 8 / 4 / 72 / 64 / 152 / 288`），状态文字统一采用 WCAG AA `*-fg` 色值，
/// 第 4 列耗时永不截断（`max_width = 0.0`），第 3 列模型标识先剥离供应商前缀与日期后缀再按需截断。
#[allow(clippy::too_many_arguments)]
fn paint_tps_gauge(
    bounds: Bounds<Pixels>,
    gauge: &GaugeSnapshot,
    scale_factor: f64,
    tokens: &DesignTokens,
    fonts: &FontFamilies,
    text_cache: &mut ShapedTextCache,
    call_hit_regions: &mut Vec<CallRowHitRegion>,
    window: &mut Window,
    cx: &mut App,
) {
    call_hit_regions.clear();
    let c = &tokens.colors;
    let origin = bounds.origin;
    let m = gauge.morph_m.clamp(0.0, 1.0);
    let hero_h = f64::from(bounds.size.height);

    let left_x = 24.0_f64;
    let readout_font_px = tokens.typography.readout_hero.size_px
        + (tokens.typography.readout.size_px - tokens.typography.readout_hero.size_px) * m as f32;
    // 4px 网格垂直锚点：展开态 top = 24px（与 left_x = 24px 对称）；
    // 操作态 top = 16px（24px TPS + 4px 间距 + 8px 游标 + 4px 间距 + 14px ms = 54px -> 上下各 16px 完美居中于 86px）
    let readout_top_y = 24.0 + (16.0 - 24.0) * m;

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

    // `tok/s` 单位标签（11px mono，右侧 8px 网格间距，光学基线对齐主读数）
    let unit_y = readout_top_y + f64::from(readout_font_px)
        - f64::from(tokens.typography.label.size_px)
        - 2.0;
    paint_cached_text(
        origin,
        text_cache,
        Vec2::new(left_x + readout_w + 8.0, unit_y),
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

    // 24 格垂直居中游标刻度尺（展开态距主读数 8px，操作态 4px，游标高 8px -> 中轴 +4px）
    let vernier_gap = 8.0 - 4.0 * m;
    let vernier_center_y = readout_top_y + f64::from(readout_font_px) + vernier_gap + 4.0;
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
        .map_or_else(|| "—".to_owned(), format_ttft_readout);
    let keys_text = gauge
        .key_counts
        .map_or_else(|| "—".to_owned(), |(ok, total)| format!("{ok} / {total}"));

    // 展开态 KPI 行：首字延迟 & 可用密钥（4px 网格：游标中轴 +16px，行距 16px，列间距 72px；WCAG AA `warn_fg`）
    let meta_fade = (1.0 - m / 0.45).clamp(0.0, 1.0) as f32;
    if meta_fade > 0.02 {
        let meta_y = vernier_center_y + 16.0;
        let val_color = if gauge.is_degraded {
            c.warn_fg.alpha(meta_fade)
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
            Vec2::new(left_x, meta_y + 16.0),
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
        let col2_x = left_x + 72.0;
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
            Vec2::new(col2_x, meta_y + 16.0),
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

    // 操作态实面底板内：游标刻度尺下方 4px（中轴 +8px）展示紧凑首字延迟读数（WCAG AA `warn_fg`）
    let compact_ms_fade = smoothstep_f64(0.35, 0.85, m) as f32;
    if compact_ms_fade > 0.02 {
        let ms_color = if gauge.is_degraded {
            c.warn_fg.alpha(compact_ms_fade)
        } else {
            c.ink_3.alpha(compact_ms_fade)
        };
        paint_cached_text(
            origin,
            text_cache,
            Vec2::new(left_x, vernier_center_y + 8.0),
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

    // 展开态左下角：4 列等宽调用日志 `HH:MM:SS  Agent  Target  XXms`（自然大气透明度衰减 1.0 → 0.58 → 0.34）
    if !gauge.recent_calls.is_empty() && m < 0.55 && gauge.labels_opacity > 0.05 {
        let base_fade = ((1.0 - m / 0.55) * gauge.labels_opacity).clamp(0.0, 1.0) as f32;
        let row_h = 20.0;
        let count = gauge.recent_calls.len().min(MAX_RECENT_CALLS_DISPLAY);
        let start_y = (hero_h - 24.0 - (count as f64) * row_h).max(vernier_center_y + 56.0);
        const ROW_OPACITIES: [f32; 3] = [1.0, 0.58, 0.34];

        let col_ts_x = left_x;
        let col_ag_x = left_x + 64.0;
        let col_tar_x = left_x + 152.0;
        let col_ms_right_x = left_x + 288.0;

        for (ix, rec) in gauge.recent_calls.iter().take(count).enumerate() {
            let is_hovered = gauge.hovered_call_id.as_deref() == Some(rec.id.as_ref());
            let row_fade = if is_hovered {
                base_fade
            } else {
                base_fade * ROW_OPACITIES.get(ix).copied().unwrap_or(0.34)
            };
            if row_fade <= 0.01 {
                continue;
            }
            let y = start_y + (ix as f64) * row_h;
            let hit_x0 = (left_x - 6.0).max(0.0);
            let hit_x1 = col_ms_right_x + 6.0;
            let hit_y0 = y - 2.0;
            let hit_y1 = y + row_h - 2.0;
            call_hit_regions.push(CallRowHitRegion {
                request_id: rec.id.to_string(),
                x0: hit_x0,
                y0: hit_y0,
                x1: hit_x1,
                y1: hit_y1,
            });
            if is_hovered {
                let hover_rect = Bounds::new(
                    point(origin.x + px(hit_x0 as f32), origin.y + px(hit_y0 as f32)),
                    size(px((hit_x1 - hit_x0) as f32), px((hit_y1 - hit_y0) as f32)),
                );
                window.paint_quad(
                    fill(hover_rect, c.hover.alpha(c.hover.a * base_fade))
                        .corner_radii(Corners::all(tokens.radius.sm)),
                );
            }

            // Col 1: HH:MM:SS
            let ts_str = rec.timestamp.as_deref().unwrap_or("—");
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_ts_x, y),
                ts_str,
                56.0,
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
                80.0,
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

            // Col 4: Latency (右对齐，永不截断：max_width = 0.0，>= 10_000ms 转紧凑秒，WCAG AA `warn_fg`/`err_fg`)
            let ms_text = format_call_latency(rec.latency_ms);
            let ms_col = match rec.status {
                NodeStatus::Warn => c.warn_fg.alpha(row_fade),
                NodeStatus::Err => c.err_fg.alpha(row_fade),
                _ => c.ink_3.alpha(row_fade),
            };
            let ms_w = paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_ms_right_x, y),
                &ms_text,
                0.0,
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

            // Col 3: Target model / tool（先剥离供应商前缀与日期后缀，再动态让出第 4 列耗时宽度，绝不撞字；WCAG AA `live_fg`）
            let tar_text = compact_call_target_label(rec.pool_label.as_ref(), rec.is_tool);
            let tar_col = if rec.is_tool {
                c.live_fg.alpha(row_fade)
            } else {
                c.ink_3.alpha(row_fade)
            };
            let tar_max_w = (col_ms_right_x - ms_w - 8.0 - col_tar_x).clamp(32.0, 96.0);
            paint_cached_text(
                origin,
                text_cache,
                Vec2::new(col_tar_x, y),
                &tar_text,
                tar_max_w,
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
        }
    }
}

/// 绘制 24 格垂直居中游标刻度尺（`align-items: center`，未点亮 `0.55` 透明度；
/// `ratio == None` 时零刻度点亮、不渲染 8px 尖端，匹配 HTML 原型 0 TPS 态）。
#[allow(clippy::too_many_arguments)]
fn paint_vernier_scale(
    origin: Point<Pixels>,
    left_x: f64,
    center_y: f64,
    ratio: Option<f64>,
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

    let tip_ix = vernier_tip_index(ratio);
    let tip_color = if is_degraded {
        colors.warn
    } else if tip_is_live {
        colors.live
    } else {
        colors.ink_3
    };

    for ix in 0..VERNIER_TICK_COUNT {
        let is_tip = tip_ix == Some(ix);
        let is_major = ix % VERNIER_MAJOR_EVERY == 0;
        let is_lit = tip_ix.is_some_and(|tip| ix < tip);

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

/// 将颜色量化为稳定缓存键（Alpha 量化为 16 阶，避免淡入淡出期间击穿整个排版缓存）并返回对应量化色值。
#[inline]
fn quantize_color_for_cache(c: Hsla) -> (u32, Hsla) {
    let rgba: Rgba = c.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a_step = (rgba.a.clamp(0.0, 1.0) * 16.0).round() as u32;
    let bits = (r << 24) | (g << 16) | (b << 8) | a_step;
    let quantized_alpha = (a_step as f32) / 16.0;
    (bits, c.alpha(quantized_alpha))
}

#[allow(clippy::too_many_arguments)]
fn get_or_shape_cached<'a>(
    cache: &'a mut ShapedTextCache,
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
    let (color_rgba_bits, quantized_color) = quantize_color_for_cache(color);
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
        color_rgba_bits,
        scale_hundredths: (scale_factor * 100.0).round() as i32,
    };
    cache.get_or_insert_with(key, || {
        if max_width > 0.0 {
            shape_canvas_text_truncated(
                text,
                max_width,
                family,
                font_size_px,
                weight,
                quantized_color,
                window,
            )
        } else {
            shape_canvas_text(text, family, font_size_px, weight, quantized_color, window)
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn measure_cached_text_width(
    cache: &mut ShapedTextCache,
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

/// 绘制带紧贴字形笔画的 8 向轮廓背衬（等价于 HTML Canvas `strokeText`，零矩形底块遮挡动效与星芒）。
#[allow(clippy::too_many_arguments)]
fn paint_text_with_halo(
    bounds: Bounds<Pixels>,
    palette: &OrreryPalette,
    cache: &mut ShapedTextCache,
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
    let w = measure_cached_text_width(
        cache,
        text,
        max_width,
        family.clone(),
        family_tag,
        font_size_px,
        weight,
        color,
        scale_factor,
        window,
    );
    let h = f64::from(font_size_px) * 1.25;
    let draw_x = match align {
        TextAlign::Left => pos.x,
        TextAlign::Center => pos.x - w * 0.5,
        TextAlign::Right => pos.x - w,
    };
    let line_h = px((font_size_px * 1.4).round());

    // 先以局部视场采样色在 8 个微偏移点绘制字形轮廓（仅保护字形笔画本身，字周与星芒 100% 透明通透）
    if halo_alpha > 0.02 && w > 0.5 {
        let center_sample = Vec2::new(draw_x + w * 0.5, pos.y + h * 0.5);
        let halo_col = sample_backdrop_color(bounds, palette, center_sample)
            .alpha((0.62 * halo_alpha).clamp(0.0, 0.72));
        let halo_shaped = get_or_shape_cached(
            cache,
            text,
            max_width,
            family.clone(),
            family_tag,
            font_size_px,
            weight,
            halo_col,
            scale_factor,
            window,
        );
        const HALO_OFFSETS: [(f64, f64); 8] = [
            (-1.2, 0.0),
            (1.2, 0.0),
            (0.0, -1.2),
            (0.0, 1.2),
            (-0.85, -0.85),
            (0.85, -0.85),
            (-0.85, 0.85),
            (0.85, 0.85),
        ];
        for (ox, oy) in HALO_OFFSETS {
            let _ = halo_shaped.paint(
                to_window_pt(bounds.origin, Vec2::new(draw_x + ox, pos.y + oy)),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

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
    cache: &mut ShapedTextCache,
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

        // 零值与空载整定为 "—"，匹配 HTML 原型 0 TPS 游标规范
        spring.set_target(0.0, true);
        assert!(!has_tps_reading(&spring));
        assert_eq!(format_tps_readout(&spring), "—");
        assert_eq!(vernier_tip_index(None), None);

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
            assert_eq!(h.formatted_tps(), "—");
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

            // 通过右下角 28×28 纯图标切换按钮（4px 网格 right=12, bottom=12）切换至操作态并确认锚定不变
            let hero_bounds_before = window.find("orrery-hero").bounds();
            let hero_h_before = f64::from(hero_bounds_before.size.height);
            assert!((hero_h_before - HERO_HEIGHT_EXPANDED_PX).abs() < 0.5);

            let toggle_bounds_before = window.find("orrery-pose-toggle-slot").bounds();
            assert!((f64::from(toggle_bounds_before.size.width) - 28.0).abs() < 0.5);
            assert!((f64::from(toggle_bounds_before.size.height) - 28.0).abs() < 0.5);
            let right_gap = f64::from(
                (hero_bounds_before.origin.x + hero_bounds_before.size.width)
                    - (toggle_bounds_before.origin.x + toggle_bounds_before.size.width),
            );
            assert!(
                (right_gap - 12.0).abs() < 0.5,
                "pose toggle must anchor 12px from right edge, got {right_gap}"
            );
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
            // 12px bottom inset + 1px border_b_1 = 13px from outer hero border box
            assert!(
                (bottom_gap - 13.0).abs() < 0.5,
                "pose toggle must anchor 12px above bottom border (13px from outer edge), got {bottom_gap}"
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

        vcx.update(|window, _cx| {
            window.activate_window();
        });
        vcx.run_until_parked();

        vcx.update(|window, cx| {
            // 聚焦正常模式下应安排下一帧原生 VSync 动画，且不重复排帧
            window.draw(cx).clear(cx);
            assert!(hero.read(cx).is_window_active());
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

            // 运行期切入 reduced_motion：立即停止后续排帧（真正 0 FPS）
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

    #[test]
    fn call_latency_and_model_label_compaction_preserve_numbers_and_strip_prefixes() {
        // 延迟永不截断：>= 10_000ms 转紧凑秒
        assert_eq!(format_call_latency(38), "38ms");
        assert_eq!(format_call_latency(9_999), "9999ms");
        assert_eq!(format_call_latency(10_000), "10.0s");
        assert_eq!(format_call_latency(12_500), "12.5s");
        assert_eq!(format_call_latency(30_000), "30.0s");
        assert_eq!(format_ttft_readout(38), "38ms");
        assert_eq!(format_ttft_readout(12_500), "12.5s");

        // 模型标识剥离供应商前缀、claude- 前缀与尾部日期后缀
        assert_eq!(
            compact_call_target_label("anthropic/claude-sonnet-4-5-20250929", false),
            "sonnet-4-5"
        );
        assert_eq!(
            compact_call_target_label("anthropic/claude-opus-4-6", false),
            "opus-4-6"
        );
        assert_eq!(
            compact_call_target_label("openai/gpt-5.4-2025-11-01", false),
            "gpt-5.4"
        );
        assert_eq!(
            compact_call_target_label("openrouter/anthropic/claude-3-7-sonnet@20250219", false),
            "3-7-sonnet"
        );
        // 工具名保持原样
        assert_eq!(compact_call_target_label("context7", true), "context7");

        // 多字节 UTF-8 中文模型名与带连字符模型名不得 panic，并正确剥离尾部日期后缀
        assert_eq!(
            compact_call_target_label("中文模型名称", false),
            "中文模型名称"
        );
        assert_eq!(
            compact_call_target_label("推理-深度思考", false),
            "推理-深度思考"
        );
        assert_eq!(
            compact_call_target_label("vendor/中文模型名称-20250929", false),
            "中文模型名称"
        );
        assert_eq!(
            compact_call_target_label("推理-深度思考-2025-11-01", false),
            "推理-深度思考"
        );

        // 86px 折叠操作态仅展示当前选中或悬停的单个 Agent 标签，避免 emoji/变音符叠字
        assert!(should_render_west_agent_label(0.0, false, false, false));
        assert!(!should_render_west_agent_label(1.0, false, false, false));
        assert!(should_render_west_agent_label(1.0, true, false, false));
        assert!(!should_render_west_agent_label(1.0, true, false, true));
        assert!(should_render_west_agent_label(1.0, false, true, true));

        // 0 TPS 游标：无读数且不点亮任何刻度；正读数正常点亮对应尖端
        let mut spring = VernierSpring::new(0.0);
        assert!(!has_tps_reading(&spring));
        assert_eq!(format_tps_readout(&spring), "—");
        assert_eq!(vernier_tip_index(None), None);
        spring.set_target(100.0, true);
        assert!(has_tps_reading(&spring));
        assert_eq!(vernier_tip_index(Some(0.5)), Some(12));
    }

    #[gpui_kit::test]
    fn unfocused_window_sleeps_at_zero_fps_and_focused_cruise_locks_to_vsync(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let main_handle = cx
            .add_window(|_window, cx| {
                let mut view = OrreryHeroView::with_reduced_motion(false, cx);
                view.complete_startup(cx);
                view.sync_scene(&sample_scene(), cx);
                view.set_tps(120.0, cx);
                // 推进至弹簧整定且越过 1.0s ProMotion 交互稳帧保持窗口、无路由/涟漪 -> 进入静默巡航态
                view.tick(1.05, 1200.0, cx);
                view
            })
            .into();
        let hero = cx
            .update_window(main_handle, |root, _window, _cx| {
                root.downcast::<OrreryHeroView>().expect("orrery root view")
            })
            .expect("read main hero handle");

        // 1. 失焦后台窗口：严格 0 FPS 休眠，不得调度任何 on_next_frame
        cx.update_window(main_handle, |_, window, cx| {
            assert!(!window.is_window_active());
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert!(!h.is_window_active());
            assert!(!h.is_animating());
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .expect("check unfocused sleep");

        // 2. 窗口获焦：observe_window_activation 立即唤醒，静默巡航切入原生 VSync on_next_frame（零 33ms/50ms 抖动定时器）
        cx.update_window(main_handle, |_, window, _cx| {
            window.activate_window();
        })
        .expect("activate main window");
        cx.run_until_parked();

        cx.update_window(main_handle, |_, window, cx| {
            assert!(window.is_window_active());
            window.draw(cx).clear(cx);
            let h = hero.read(cx);
            assert!(h.is_window_active());
            assert!(h.is_animating());
            assert!(!h.is_high_rate_animating());
            assert_eq!(window.simulate_next_frame(cx), 1);

            // 操作态静默巡航同样锁定原生 VSync（先确认 1.0s 内处于高刷保持，越过 1.0s 后进入静默巡航）
            hero.update(cx, |h, cx| {
                h.set_pose(CameraPose::Operational, cx);
                h.tick(0.45, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            assert!(hero.read(cx).is_high_rate_animating());
            hero.update(cx, |h, cx| {
                h.tick(0.60, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            assert!(!hero.read(cx).is_high_rate_animating());
            assert_eq!(window.simulate_next_frame(cx), 1);
        })
        .expect("check focused vsync cruise");

        // 3. 切到另一窗口（主窗口失焦）：清空失焦前遗留的最后一拍 VSync 回调后立即进入永久 0 FPS 休眠
        let other_handle = cx
            .add_window(|_window, cx| OrreryHeroView::with_reduced_motion(true, cx))
            .into();
        cx.update_window(other_handle, |_, window, _cx| {
            window.activate_window();
        })
        .expect("activate other window");
        cx.run_until_parked();

        cx.update_window(main_handle, |_, window, cx| {
            assert!(!window.is_window_active());
            // 若失焦瞬间恰有上一帧挂载的回调，该回调检测到失焦后自行退出、绝不续排
            let _ = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            assert!(!hero.read(cx).is_window_active());
            assert!(!hero.read(cx).is_animating());
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .expect("check re-entered unfocused 0fps sleep");
    }

    #[gpui_kit::test]
    fn prebaked_backdrop_bgra_byte_order_cache_hits_and_zero_steady_dot_quads(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        // 1. 验证 GPUI Metal/WGPU BGRA8Unorm 字节序打包 [B, G, R, A]
        assert_eq!(
            pack_rgba_to_gpui_bgra(0x14, 0x28, 0x3C, 0xFF),
            [0x3C, 0x28, 0x14, 0xFF]
        );

        // 2. 验证深/浅主题与操作态实面底板的离屏 BGRA 像素精确性
        let mut grid = CachedBaseDotGrid::default();
        grid.ensure_synced(640.0, 0.0, 0.0, false, 2.0);
        let light_pal = OrreryPalette::light();
        let light_img = bake_backdrop_render_image(
            640.0,
            344.0,
            2.0,
            &light_pal,
            [0xF7, 0xF7, 0xF8],
            &grid,
            -132.0,
            0.0,
        );
        let light_size = light_img.size(0);
        assert_eq!(light_size.width.0, 1280);
        assert_eq!(light_size.height.0, 688);
        let light_bytes = light_img.as_bytes(0).expect("light backdrop bytes");
        // 浅色边缘 (0, 0) 应为 #ECECEE -> BGRA [0xEE, 0xEC, 0xEC, 0xFF]（允许点阵微弱混色误差 <= 8）
        assert!((i16::from(light_bytes[0]) - 0xEE).abs() <= 8);
        assert!((i16::from(light_bytes[1]) - 0xEC).abs() <= 8);
        assert!((i16::from(light_bytes[2]) - 0xEC).abs() <= 8);
        assert_eq!(light_bytes[3], 255);

        grid.ensure_synced(640.0, 1.0, 0.0, true, 2.0);
        let dark_pal = OrreryPalette::dark();
        let slab_rgb = [0x11, 0x12, 0x16];
        let dark_ops_img =
            bake_backdrop_render_image(640.0, 86.0, 2.0, &dark_pal, slab_rgb, &grid, 176.0, 1.0);
        let dark_bytes = dark_ops_img.as_bytes(0).expect("dark ops backdrop bytes");
        // 实面底板内像素 (10, 10) 必须精确等于 pack_rgba_to_gpui_bgra(0x11, 0x12, 0x16, 0xFF)
        let off = (10 * 1280 + 10) * 4;
        assert_eq!(&dark_bytes[off..off + 4], &[0x16, 0x12, 0x11, 0xFF]);

        // 3. GPUI 无头窗口验证：稳态零重建、零点阵 quad、总动态 quad < 900，活跃涟漪仅局部绘制
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(false, cx);
            view.complete_startup(cx);
            view.sync_scene(&sample_scene(), cx);
            view.set_tps(142.0, cx);
            view.tick(0.65, 1200.0, cx);
            view
        });

        vcx.update(|window, cx| {
            // 浅色展开态首帧构建底图，二次渲染命中缓存（0 重建）且发射 0 点阵 quad、总动态 quad < 900
            window.draw(cx).clear(cx);
            let builds_after_first = hero.read(cx).backdrop_rebuild_count();
            assert_eq!(builds_after_first, 1);
            assert!(hero.read(cx).cached_backdrop_image().is_some());
            assert_eq!(
                hero.read(cx).last_frame_dot_quads(),
                0,
                "steady non-ripple frame must emit 0 dot quads"
            );
            assert!(
                hero.read(cx).last_frame_dynamic_quads() < 900,
                "steady frame dynamic quads must stay < 900, got {}",
                hero.read(cx).last_frame_dynamic_quads()
            );

            // 连续稳态帧不得重建底图
            hero.update(cx, |h, cx| h.tick(0.5, 1200.0, cx));
            window.draw(cx).clear(cx);
            assert_eq!(
                hero.read(cx).backdrop_rebuild_count(),
                builds_after_first,
                "steady expanded frame must hit prebaked RenderImage cache with 0 rebuilds"
            );
            assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);

            // 切深色主题触发一次底图重建，随后稳态零重建
            apply_theme(ThemeMode::Dark, cx);
            window.draw(cx).clear(cx);
            let builds_dark = hero.read(cx).backdrop_rebuild_count();
            assert_eq!(builds_dark, builds_after_first + 1);
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).backdrop_rebuild_count(), builds_dark);

            // 切操作态触发一次重建，稳态零重建且点阵 quad = 0
            hero.update(cx, |h, cx| {
                h.set_pose(CameraPose::Operational, cx);
                h.tick(0.45, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            let builds_ops = hero.read(cx).backdrop_rebuild_count();
            assert_eq!(builds_ops, builds_dark + 1);
            assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).backdrop_rebuild_count(), builds_ops);

            // 回到展开态并发射路由激发局部有向涟漪：仅包围盒内少量点阵 quad 发射（远小于全量 ~5,000）
            hero.update(cx, |h, cx| {
                h.set_pose(CameraPose::Expanded, cx);
                h.tick(0.50, 1200.0, cx);
                assert!(h.launch_route(
                    RouteRequest {
                        id: 88,
                        agent_id: "claude".into(),
                        pool_id: "anthropic".into(),
                        tool_id: None,
                        status: NodeStatus::Live,
                    },
                    cx,
                ));
                h.tick(0.25, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            let ripple_quads = hero.read(cx).last_frame_dot_quads();
            assert!(
                ripple_quads > 0 && ripple_quads < 800,
                "active ripple overlay should emit only local bounding-box dots (0 < n < 800), got {ripple_quads}"
            );
        });
    }

    #[gpui_kit::test]
    async fn hovering_agent_highlights_conduit_and_drives_preview_tps_ttft(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestEventExt as _;
        use gpui_kit::test::TestWindowExt as _;

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let hovered_log: Rc<RefCell<Vec<Option<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let hovered_slot = hovered_log.clone();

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
                            let mut metas = HashMap::new();
                            metas.insert(
                                "claude".to_owned(),
                                AgentOrreryMeta {
                                    tps: 142.0,
                                    ttft_ms: Some(38),
                                },
                            );
                            metas.insert(
                                "codex".to_owned(),
                                AgentOrreryMeta {
                                    tps: 58.0,
                                    ttft_ms: Some(29),
                                },
                            );
                            let mut view = OrreryHeroView::with_reduced_motion(true, cx)
                                .on_agent_hover(move |agent_id, _, _| {
                                    hovered_slot.borrow_mut().push(agent_id.map(str::to_owned));
                                });
                            view.sync_scene(&sample_scene(), cx);
                            view.set_tps(142.0, cx);
                            view.set_ttft_ms(Some(38), cx);
                            view.set_agent_metas(metas, cx);
                            view
                        })
                    },
                )
            })
            .await
            .expect("open headless window for agent hover test");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            let (origin, codex_pt) = {
                let h = hero.read(cx);
                let origin = h.shared.borrow().last_bounds.origin;
                let region = h
                    .last_hit_regions()
                    .into_iter()
                    .find(|r| matches!(&r.target, HitTarget::Agent(id) if id == "codex"))
                    .expect("codex agent hit region");
                (
                    origin,
                    point(
                        origin.x + px(region.center.x as f32),
                        origin.y + px(region.center.y as f32),
                    ),
                )
            };

            // 悬停到 codex 节点：触发 on_agent_hover，立即高亮其连接池 anthropic，并预览 58 tok/s / 29ms
            window.pointer_move(codex_pt, None, cx);
            {
                let h = hero.read(cx);
                assert_eq!(h.tps_target(), 58.0);
                assert_eq!(h.effective_ttft_ms(), Some(29));
                assert_eq!(h.simulation().hovered_agent(), Some("codex"));
                let frame = h.simulation().project_frame(1200.0, 2.0);
                assert!(
                    frame
                        .pools
                        .iter()
                        .find(|p| p.id == "anthropic")
                        .expect("anthropic pool")
                        .is_active
                );
            }
            assert_eq!(*hovered_log.borrow(), vec![Some("codex".to_owned())]);

            // 移出到空白区两次：首次恢复基线，第二次节流不重复触发回调
            let empty_a = point(origin.x + px(16.0), origin.y + px(16.0));
            let empty_b = point(origin.x + px(18.0), origin.y + px(18.0));
            window.pointer_move(empty_a, None, cx);
            window.pointer_move(empty_b, None, cx);
            {
                let h = hero.read(cx);
                assert_eq!(h.tps_target(), 142.0);
                assert_eq!(h.effective_ttft_ms(), Some(38));
                assert_eq!(h.simulation().hovered_agent(), None);
            }
            assert_eq!(*hovered_log.borrow(), vec![Some("codex".to_owned()), None]);

            // 外部预览未接管 Agent（dsh: 0 TPS / None TTFT）显示 '—' 与 None TTFT，离开后恢复
            hero.update(cx, |h, cx| {
                h.set_preview_tps(Some(0.0), cx);
                h.set_preview_ttft(None, cx);
            });
            assert_eq!(hero.read(cx).formatted_tps(), "—");
            assert_eq!(hero.read(cx).effective_ttft_ms(), None);

            hero.update(cx, |h, cx| {
                h.set_preview_tps(Some(77.0), cx);
                h.set_preview_ttft(Some(41), cx);
            });
            assert_eq!(hero.read(cx).formatted_tps(), "77");
            assert_eq!(hero.read(cx).effective_ttft_ms(), Some(41));
        })
        .expect("run hover assertions");
    }

    #[gpui_kit::test]
    fn setters_short_circuit_equal_inputs_and_text_cache_quantizes_alpha(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let notify_count = Rc::new(RefCell::new(0usize));
        let counter_slot = notify_count.clone();
        let (hero, vcx) =
            cx.add_window_view(move |_window, cx| OrreryHeroView::with_reduced_motion(true, cx));
        let _sub = vcx.update(|_window, cx| {
            cx.observe(&hero, move |_, _| {
                *counter_slot.borrow_mut() += 1;
            })
        });

        let scene = sample_scene();
        let mut statuses = HashMap::new();
        statuses.insert("codex".to_owned(), NodeStatus::Err);
        let calls = vec![
            OrreryCallRecord::new(
                "c-1",
                "Claude",
                "anthropic/claude-opus-4-6",
                12_500,
                NodeStatus::Warn,
            )
            .with_timestamp("13:02:15"),
        ];

        // 首次写入触发通知（退出本次 update 时刷新 GPUI observer 队列）
        vcx.update(|_window, cx| {
            hero.update(cx, |h, cx| {
                h.sync_scene(&scene, cx);
                h.set_agent_statuses(statuses.clone(), cx);
                h.set_recent_calls(calls.clone(), cx);
                h.set_tps(88.0, cx);
                h.set_preview_tps(Some(44.0), cx);
                h.set_preview_ttft(Some(29), cx);
            });
        });
        let after_first = *notify_count.borrow();
        assert!(after_first > 0);

        // 重复写入完全相同输入：全部短路，通知计数零增长
        vcx.update(|_window, cx| {
            hero.update(cx, |h, cx| {
                h.sync_scene(&scene, cx);
                h.set_agent_statuses(statuses, cx);
                h.set_recent_calls(calls, cx);
                h.set_tps(88.0, cx);
                h.set_preview_tps(Some(44.0), cx);
                h.set_preview_ttft(Some(29), cx);
            });
        });
        assert_eq!(
            *notify_count.borrow(),
            after_first,
            "equal setter inputs must short-circuit without calling cx.notify()"
        );

        vcx.update(|window, cx| {
            // 16 阶 Alpha 量化：相近透明度命中同一排版缓存条目
            let c = zp_tokens(cx).colors.ink;
            let (b1, _) = quantize_color_for_cache(c.alpha(0.501));
            let (b2, _) = quantize_color_for_cache(c.alpha(0.515));
            assert_eq!(b1, b2);

            let mut cache = ShapedTextCache::default();
            let font_mono = zp_fonts(cx).mono;
            let _ = get_or_shape_cached(
                &mut cache,
                "context7",
                0.0,
                font_mono.clone(),
                1,
                11.0,
                FontWeight::MEDIUM,
                c.alpha(0.501),
                2.0,
                window,
            );
            let _ = get_or_shape_cached(
                &mut cache,
                "context7",
                0.0,
                font_mono,
                1,
                11.0,
                FontWeight::MEDIUM,
                c.alpha(0.515),
                2.0,
                window,
            );
            assert_eq!(cache.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn breathing_veil_32_frames_bgra_accuracy_zero_steady_rebuilds_and_zero_dot_quads(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        // 1. 验证 32 帧 96×24 预烘焙宇宙呼吸光罩尺寸、帧数、BGRA 精确度与无缝 24s 周期
        let light_pal = OrreryPalette::light();
        let light_veil = bake_breathing_veil_render_image(&light_pal);
        assert_eq!(light_veil.frame_count(), BREATHING_VEIL_FRAMES);
        assert_eq!(light_veil.size(0).width.0, BREATHING_VEIL_WIDTH as i32);
        assert_eq!(light_veil.size(0).height.0, BREATHING_VEIL_HEIGHT as i32);

        let dark_pal = OrreryPalette::dark();
        let dark_veil = bake_breathing_veil_render_image(&dark_pal);
        assert_eq!(dark_veil.frame_count(), BREATHING_VEIL_FRAMES);

        let max_alpha_u8 = (BREATHING_VEIL_MAX_ALPHA * 255.0).round() as u8;
        let sample_tx = 48usize;
        let sample_ty = 12usize;
        let sample_u = (sample_tx as f64 + 0.5) / f64::from(BREATHING_VEIL_WIDTH);
        let sample_v = (sample_ty as f64 + 0.5) / f64::from(BREATHING_VEIL_HEIGHT);
        let expected_light_rgb = light_pal.sample_backdrop_rgb_u8_uv(sample_u, sample_v);
        let expected_dark_rgb = dark_pal.sample_backdrop_rgb_u8_uv(sample_u, sample_v);
        let off = (sample_ty * (BREATHING_VEIL_WIDTH as usize) + sample_tx) * 4;

        let mut light_alphas = Vec::with_capacity(BREATHING_VEIL_FRAMES);
        for frame_ix in 0..BREATHING_VEIL_FRAMES {
            let l_bytes = light_veil.as_bytes(frame_ix).expect("light veil frame");
            let d_bytes = dark_veil.as_bytes(frame_ix).expect("dark veil frame");
            assert_eq!(
                l_bytes.len(),
                (BREATHING_VEIL_WIDTH * BREATHING_VEIL_HEIGHT * 4) as usize
            );
            // BGRA 字节序 [B, G, R, A] 必须精确匹配径向大气色 G(u, v)
            assert_eq!(
                &l_bytes[off..off + 3],
                &[
                    expected_light_rgb[2],
                    expected_light_rgb[1],
                    expected_light_rgb[0]
                ]
            );
            assert_eq!(
                &d_bytes[off..off + 3],
                &[
                    expected_dark_rgb[2],
                    expected_dark_rgb[1],
                    expected_dark_rgb[0]
                ]
            );
            assert!(l_bytes[off + 3] <= max_alpha_u8);
            assert!(d_bytes[off + 3] <= max_alpha_u8);
            light_alphas.push(l_bytes[off + 3]);
        }
        // 呼吸波必须随相位平滑起伏，不得退化为常亮静态图
        let min_a = light_alphas.iter().copied().min().unwrap_or(0);
        let max_a = light_alphas.iter().copied().max().unwrap_or(0);
        assert!(
            max_a > min_a + 10,
            "breathing veil alpha must oscillate across 32 frames, got [{min_a}, {max_a}]"
        );
        assert_eq!(breathing_veil_frame_index(0.0), 0);
        assert_eq!(breathing_veil_frame_index(12.0), 16);
        assert_eq!(breathing_veil_frame_index(24.0), 0);

        // 2. 无头 GPUI 窗口验证：稳态 0 重建、last_frame_dot_quads() == 0、仅主题切换重建 1 次
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(false, cx);
            view.complete_startup(cx);
            view.sync_scene(&sample_scene(), cx);
            view.tick(1.05, 1200.0, cx);
            view
        });

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).breathing_veil_rebuild_count(), 1);
            assert_eq!(
                hero.read(cx)
                    .cached_breathing_veil_image()
                    .expect("breathing veil cached")
                    .frame_count(),
                BREATHING_VEIL_FRAMES
            );
            assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);

            // 推进多个稳态帧（跨呼吸周期不同帧号）：0 重建且点阵 quad 严格为 0
            for _ in 0..4 {
                hero.update(cx, |h, cx| h.tick(1.5, 1200.0, cx));
                window.draw(cx).clear(cx);
                assert_eq!(hero.read(cx).breathing_veil_rebuild_count(), 1);
                assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);
            }

            // 切深色主题触发 1 次重建并 drop 旧纹理，随后继续 0 重建
            apply_theme(ThemeMode::Dark, cx);
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).breathing_veil_rebuild_count(), 2);
            hero.update(cx, |h, cx| h.tick(1.0, 1200.0, cx));
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).breathing_veil_rebuild_count(), 2);
            assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);
        });
    }

    #[gpui_kit::test]
    fn star_twinkle_no_glow_and_12_tier_slim_comet_tail(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        // 1. 验证 12 档纤细彗尾描边宽度平滑渐细（0.50px -> 1.80px 单调递增）
        assert_eq!(COMET_TAIL_BUCKETS, 12);
        assert!((comet_tail_bucket_width(0) - 0.50).abs() < 1e-4);
        assert!((comet_tail_bucket_width(COMET_TAIL_BUCKETS - 1) - 1.80).abs() < 1e-4);
        for ix in 1..COMET_TAIL_BUCKETS {
            assert!(comet_tail_bucket_width(ix) > comet_tail_bucket_width(ix - 1));
        }

        // 2. 验证静默帧 0 点阵 quad，活跃路由时仅局部尾迹与涟漪唤醒少量点阵并零矩形光斑
        let (hero, vcx) = cx.add_window_view(|_window, cx| {
            let mut view = OrreryHeroView::with_reduced_motion(false, cx);
            view.complete_startup(cx);
            view.sync_scene(&sample_scene(), cx);
            view.tick(1.05, 1200.0, cx);
            view
        });

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(hero.read(cx).last_frame_dot_quads(), 0);

            hero.update(cx, |h, cx| {
                assert!(h.launch_route(
                    RouteRequest {
                        id: 42,
                        agent_id: "claude".into(),
                        pool_id: "zenmux".into(),
                        tool_id: Some("mcp-search".into()),
                        status: NodeStatus::Warn,
                    },
                    cx,
                ));
                h.tick(0.25, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            assert!(hero.read(cx).last_frame_dot_quads() > 0);
        });
    }

    #[test]
    fn pose_chevron_rotates_continuously_from_0_to_pi() {
        assert!((pose_chevron_angle_rad(0.0) - 0.0).abs() < 1e-9);
        assert!((pose_chevron_angle_rad(0.5) - PI * 0.5).abs() < 1e-9);
        assert!((pose_chevron_angle_rad(1.0) - PI).abs() < 1e-9);
        assert!((pose_chevron_angle_rad(-0.5) - 0.0).abs() < 1e-9);
        assert!((pose_chevron_angle_rad(1.5) - PI).abs() < 1e-9);

        let center = Vec2::new(7.0, 7.0);
        // m = 0.0 (0°): 顶点朝上（apex.y < center.y）
        let up = rotated_chevron_points(center, pose_chevron_angle_rad(0.0));
        assert!(up[1].y < center.y);
        assert!((up[1].x - center.x).abs() < 1e-9);

        // m = 0.5 (90°): 顶点平滑旋转至正右方（apex.x > center.x, apex.y == center.y）
        let mid = rotated_chevron_points(center, pose_chevron_angle_rad(0.5));
        assert!(mid[1].x > center.x);
        assert!((mid[1].y - center.y).abs() < 1e-9);

        // m = 1.0 (180°): 顶点朝下（apex.y > center.y）
        let down = rotated_chevron_points(center, pose_chevron_angle_rad(1.0));
        assert!(down[1].y > center.y);
        assert!((down[1].x - center.x).abs() < 1e-9);

        // 刚体旋转全程保持两臂长度不变
        let arm_up = up[0].distance(up[1]);
        let arm_mid = mid[0].distance(mid[1]);
        let arm_down = down[0].distance(down[1]);
        assert!((arm_up - arm_mid).abs() < 1e-9);
        assert!((arm_up - arm_down).abs() < 1e-9);
    }

    #[gpui_kit::test]
    fn promotion_one_second_post_input_hold_transitions_to_quiet_cruise_and_unfocused_zero_fps(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let main_handle = cx
            .add_window(|_window, cx| {
                let mut view = OrreryHeroView::with_reduced_motion(false, cx);
                view.complete_startup(cx);
                view.sync_scene(&sample_scene(), cx);
                // 模拟 120Hz ProMotion 屏幕实测 VSync 帧间隔（8.33ms < 1/90s）
                view.set_ema_frame_dt_for_test(1.0 / 120.0);
                view
            })
            .into();
        let hero = cx
            .update_window(main_handle, |root, _window, _cx| {
                root.downcast::<OrreryHeroView>().expect("orrery root view")
            })
            .expect("read hero handle");

        cx.update_window(main_handle, |_, window, _cx| {
            window.activate_window();
        })
        .expect("activate window");
        cx.run_until_parked();

        let notify_count = Rc::new(RefCell::new(0usize));
        let notify_slot = notify_count.clone();
        let _sub = cx
            .update_window(main_handle, |_, _window, cx| {
                cx.observe(&hero, move |_, _| {
                    *notify_slot.borrow_mut() += 1;
                })
            })
            .expect("subscribe notify observer");

        // 1. 交互（TPS 目标变化）触发 1.0s ProMotion 高刷保持：即使弹簧在 0.65s 整定，仍保持全速 120Hz
        cx.update_window(main_handle, |_, window, cx| {
            hero.update(cx, |h, cx| {
                h.set_tps(128.0, cx);
                h.tick(0.65, 1200.0, cx);
                assert!(h.tps_is_settled());
            });
            window.draw(cx).clear(cx);
            assert!(
                hero.read(cx).is_high_rate_animating(),
                "ProMotion 1.0s post-input hold must stay high-rate at 0.65s after TPS change"
            );
        })
        .expect("setup ProMotion hold");

        // 高刷保持期内连续 VSync 每拍均唤醒（不跳过奇数帧；退出 update_window 时刷新 GPUI observer）
        let before_hold_ticks = *notify_count.borrow();
        cx.update_window(main_handle, |_, window, cx| {
            assert_eq!(window.simulate_next_frame(cx), 1);
        })
        .expect("simulate high-rate VSync frame");
        assert!(
            *notify_count.borrow() > before_hold_ticks,
            "high-rate ProMotion hold must not skip VSync frames"
        );

        // 2. 越过 1.0s 保持窗口（累计 1.05s）：平稳回落至静默巡航 2× VSync 分频（60fps）
        cx.update_window(main_handle, |_, window, cx| {
            hero.update(cx, |h, cx| {
                h.tick(0.40, 1200.0, cx);
            });
            window.draw(cx).clear(cx);
            assert!(
                !hero.read(cx).is_high_rate_animating(),
                "must transition cleanly to quiet cruise after 1.0s post-input hold"
            );
        })
        .expect("transition to quiet cruise");

        // 120Hz ProMotion 静默巡航：第 1 拍跳过奇数帧并挂载下一拍，第 2 拍再通知重绘（精确 60fps）
        let before_skip = *notify_count.borrow();
        cx.update_window(main_handle, |_, window, cx| {
            assert_eq!(window.simulate_next_frame(cx), 1);
        })
        .expect("simulate skipped odd VSync frame");
        assert_eq!(
            *notify_count.borrow(),
            before_skip,
            "ProMotion quiet cruise must skip odd VSync frame"
        );
        cx.update_window(main_handle, |_, window, cx| {
            assert_eq!(window.simulate_next_frame(cx), 1);
        })
        .expect("simulate active even VSync frame");
        assert!(
            *notify_count.borrow() > before_skip,
            "ProMotion quiet cruise must notify on even VSync frame"
        );

        // 3. 悬停变化与姿态切换同样刷新 1.0s ProMotion 保持窗口
        cx.update_window(main_handle, |_, window, cx| {
            hero.update(cx, |h, cx| {
                h.set_hovered_agent(Some("claude".into()), cx);
            });
            assert!(hero.read(cx).is_high_rate_animating());
            hero.update(cx, |h, cx| {
                h.tick(1.05, 1200.0, cx);
            });
            assert!(!hero.read(cx).is_high_rate_animating());

            hero.update(cx, |h, cx| {
                h.toggle_pose(window, cx);
                h.tick(0.45, 1200.0, cx);
            });
            assert!(hero.read(cx).is_high_rate_animating());
            hero.update(cx, |h, cx| {
                h.tick(0.60, 1200.0, cx);
            });
            assert!(!hero.read(cx).is_high_rate_animating());
        })
        .expect("verify hover and pose ProMotion hold");

        // 4. 失焦后台窗口：即使刚发生交互，仍严格保持 0 FPS（0 on_next_frame）
        let other_handle = cx
            .add_window(|_window, cx| OrreryHeroView::with_reduced_motion(true, cx))
            .into();
        cx.update_window(other_handle, |_, window, _cx| {
            window.activate_window();
        })
        .expect("focus other window");
        cx.run_until_parked();

        cx.update_window(main_handle, |_, window, cx| {
            assert!(!window.is_window_active());
            hero.update(cx, |h, cx| {
                h.set_tps(164.0, cx);
            });
            let _ = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            assert!(!hero.read(cx).is_window_active());
            assert!(!hero.read(cx).is_animating());
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .expect("verify unfocused 0fps sleep");
    }

    #[gpui_kit::test]
    async fn clicking_call_feed_row_emits_call_record_clicked_event_and_callback(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{WindowBounds, WindowOptions};

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let callback_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let cb_ids_clone = callback_ids.clone();
        let (handle, hero) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1080.0), px(400.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| {
                        cx.new(|cx| {
                            OrreryHeroView::with_reduced_motion(true, cx).on_call_record_click(
                                move |req_id, _, _| {
                                    cb_ids_clone.borrow_mut().push(req_id.to_string());
                                },
                            )
                        })
                    },
                )
            })
            .await
            .expect("open orrery call feed click window");

        let emitted_ids: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let emitted_clone = emitted_ids.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&hero, move |_, ev: &OrreryHeroEvent, _| {
                if let OrreryHeroEvent::CallRecordClicked(id) = ev {
                    emitted_clone.borrow_mut().push(id.clone());
                }
            })
        });

        cx.update_window(handle, |_, window, cx| {
            hero.update(cx, |h, cx| {
                h.complete_startup(cx);
                h.set_recent_calls(
                    vec![
                        OrreryCallRecord::new(
                            "req_orrery_click_01",
                            "Claude Code",
                            "claude-opus-4-6",
                            142,
                            NodeStatus::Neutral,
                        )
                        .with_timestamp("12:34:56"),
                    ],
                    cx,
                );
            });
            window.render_frame(cx);

            let hit_regions = hero.read(cx).last_call_hit_regions();
            assert_eq!(hit_regions.len(), 1);
            assert_eq!(hit_regions[0].0, "req_orrery_click_01");
            window.click_at("orrery-hero", hit_regions[0].1.center(), cx);
            window.render_frame(cx);
        })
        .expect("click call feed row in expanded orrery");

        assert_eq!(
            emitted_ids.borrow().as_slice(),
            &["req_orrery_click_01".to_string()]
        );
        assert_eq!(
            callback_ids.borrow().as_slice(),
            &["req_orrery_click_01".to_string()]
        );
    }
}
