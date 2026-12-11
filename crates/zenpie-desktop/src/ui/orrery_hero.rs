//! 天体仪（Orrery）Hero 的 GPUI 单画布渲染器。
//!
//! 严格遵循 `docs/specs/orrery.md` 与 `DESIGN.md`：
//! - 单一 `canvas()` 元素逐帧绘制全部宇宙几何（点阵用 `paint_quad`，环/导管/路由用 `PathBuilder` + `paint_path`，标签与读数用 `WindowTextSystem::shape_line`）；
//! - 严禁 glow、blur、径向光晕与毛玻璃，严禁核心圆形底座/徽章/环绕光环；
//! - 所有色值仅来自 `crate::theme::zp_colors(cx)` 与 `crate::orrery::math::OrreryPalette::{light, dark}`，不出现裸 hex/rgb 字面量；
//! - 展开态（344px）与操作态（86px）共用同一套几何投影与 `morph_m ∈ [0, 1]` 参数，收起 360ms / 展开 440ms（`ease-drawer`）；
//! - 姿态切换按钮锚定在右下角固定坐标（不漂移）；
//! - 主读数使用唯一一处 `Geist Pixel Square`（展开 32px / 操作 24px）配 `VernierSpring` 驱动的游标刻度尺；
//! - `reduced_motion` 下完全静止且停止调度 `on_next_frame`，静态零 CPU 占用。

mod backdrop;
mod format;
mod hud;
mod paint_nodes;
mod paint_rings;
mod paint_routes;
mod render;
mod state;
mod text;

#[cfg(test)]
mod tests_backdrop;
#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_interaction;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    App, Bounds, Context, EventEmitter, Hitbox, Pixels, SharedString, Subscription, Window,
};

pub use crate::orrery::AgentOrreryMeta;
use crate::orrery::{
    CachedBaseDotGrid, CameraPose, DirectionalRipple, HitRegion, HitTarget, NodeStatus,
    OrreryFrame, OrreryPalette, OrrerySceneInput, OrrerySimulation, VernierSpring,
};
use crate::theme::FontFamilies;
use crate::tokens::{DesignTokens, ThemeMode};

use backdrop::{CachedBackdropImage, CachedBreathingVeil, RippleVisitTracker};
use text::ShapedTextCache;

#[cfg(test)]
use backdrop::{
    BREATHING_VEIL_FRAMES, BREATHING_VEIL_HEIGHT, BREATHING_VEIL_WIDTH, BackdropBakeParams,
    bake_backdrop_render_image, bake_breathing_veil_render_image, breathing_veil_frame_index,
    pack_rgba_to_gpui_bgra,
};
#[cfg(test)]
use format::{
    compact_call_target_label, format_call_latency, format_tps_readout, format_ttft_readout,
    has_tps_reading, pose_chevron_angle_rad, rotated_chevron_points, vernier_tip_index,
};
#[cfg(test)]
use paint_nodes::should_render_west_agent_label;
#[cfg(test)]
use paint_routes::{COMET_TAIL_BUCKETS, comet_tail_bucket_width};

/// 默认游标刻度尺上限（TPS）。实际读数超过此值时自动温和扩容，保证指针不过界裁切。
const DEFAULT_TPS_SCALE_MAX: f64 = 200.0;

/// 展开态底部最多展示的真实调用记录条数。
const MAX_RECENT_CALLS_DISPLAY: usize = 3;

/// 单帧时间增量安全上限（秒），避免系统休眠恢复时产生巨幅跳变。
const MAX_FRAME_DT_SECS: f64 = 0.10;

/// 悬停切换后的短时高频过渡窗口（匹配 `DESIGN.md` 110–140ms 悬停反馈）。
const HOVER_TRANSITION_WINDOW: Duration = Duration::from_millis(160);

/// Zed ProMotion 交互后高刷保持窗口（1.0s）：交互结束后保持原生 VSync 不降频，避免 macOS ProMotion 中途降频卡顿。
const PROMOTION_POST_INPUT_HOLD: Duration = Duration::from_secs(1);

/// 120Hz ProMotion 检测阈值：当实测 VSync 帧间隔低于 `1/90s` 时，静默巡航可按整数 2 分频锁定 60fps（零抖动且减半 GPU 唤醒）。
const HIGH_REFRESH_DT_THRESHOLD_SECS: f64 = 1.0 / 90.0;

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

/// 单帧绘制各图层共享的只读上下文（避免各 `paint_*` 助手重复传递 8+ 个帧级参数）。
struct PaintCtx<'a> {
    bounds: Bounds<Pixels>,
    frame: &'a OrreryFrame,
    scale_factor: f64,
    orbit_time_secs: f64,
    reduced_motion: bool,
    mode: ThemeMode,
    palette: &'a OrreryPalette,
    tokens: &'a DesignTokens,
    fonts: &'a FontFamilies,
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
    ripple_visits: RippleVisitTracker,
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
            ripple_visits: RippleVisitTracker::default(),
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
}
