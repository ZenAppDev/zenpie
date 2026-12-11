//! 双镜头姿态、点阵输出与单帧投影快照类型。

use super::constants::{
    HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX, TILT_EXPANDED_DEG, TILT_OPERATIONAL_DEG,
};
use super::point_cloud::CorePointProjected;
use super::primitives::{CubicBezier2D, Vec2, Vec3};
use super::rings::{AlignmentLine, RingId, RingSnapshot};
use super::scene::{NodeStatus, ToolKind};

/// 天体仪镜头姿态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraPose {
    /// 展开态：344px 高，俯视约 20°。
    Expanded,
    /// 操作态：86px 高，接近赤道平视，左侧 176px 实面 + 132px 半色调过渡带。
    Operational,
}

impl CameraPose {
    #[must_use]
    pub const fn target_morph(self) -> f64 {
        match self {
            CameraPose::Expanded => 0.0,
            CameraPose::Operational => 1.0,
        }
    }
}

/// 由姿态参数 `m ∈ [0, 1]` 推导出的 Hero 高度（px）。
#[must_use]
pub fn hero_height_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    HERO_HEIGHT_EXPANDED_PX + (HERO_HEIGHT_OPERATIONAL_PX - HERO_HEIGHT_EXPANDED_PX) * m
}

/// 由姿态参数 `m ∈ [0, 1]` 推导出的镜头俯视角（度）。
#[must_use]
pub fn camera_tilt_deg_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    TILT_EXPANDED_DEG + (TILT_OPERATIONAL_DEG - TILT_EXPANDED_DEG) * m
}

/// 操作态左侧实材质底板与半色调过渡带几何（宽度恒定，不随 TPS/延迟伸缩）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OperationalSlabGeometry {
    /// 左侧实面固定宽度（176px）。
    pub solid_width_px: f64,
    /// 半色调过渡带固定宽度（132px）。
    pub halftone_seam_width_px: f64,
    /// 凝结进度（等于当前姿态参数 `m`：`0.0` 完全展开，`1.0` 完全收起）。
    pub condensation: f64,
}

/// 点阵方点的三档标准尺寸（DESIGN.md：1px / 1.5px / 2px）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotSize {
    Px1,
    Px1_5,
    Px2,
}

impl DotSize {
    #[must_use]
    pub const fn as_px(self) -> f64 {
        match self {
            DotSize::Px1 => 1.0,
            DotSize::Px1_5 => 1.5,
            DotSize::Px2 => 2.0,
        }
    }
}

/// 点阵空间中的单个方形点（用于 `canvas()` 批量 `paint_quad`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatrixDot {
    /// 已吸附到设备像素的宇宙点中心坐标（含引力透镜与涟漪位移）。
    pub position: Vec2,
    /// 未受引力透镜弯曲的 10px 基准网格中心坐标（用于零切缝半色调方格对齐）。
    pub grid_position: Vec2,
    /// 虚材质宇宙点阵三档标准尺寸。
    pub size: DotSize,
    /// 半色调过渡带方格边长（px，10px → 0px，按 `PITCH * u^0.85` 平滑收缩）。
    pub render_size_px: f64,
    /// 亮度倍数（`0.0` 为完全淡出，`1.0` 为基准 `grid-dot`，`> 1.0` 为涟漪增亮）。
    pub brightness: f64,
    /// 半色调过渡带覆墨比例（`0.0` 为纯虚点阵，`1.0` 为左侧 176px 实面）。
    pub halftone_coverage: f64,
    /// 对象级状态染色（有向涟漪经过时携带，`Neutral` 表示中性色）。
    pub tint: NodeStatus,
}

/// 投影后的 Agent 节点（西侧子午弧固定位，永不漂移）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedAgent {
    pub id: String,
    pub label: String,
    pub selected: bool,
    /// 对象级状态色（冲突为 `Err`、待同步为 `Warn`、正常为 `Neutral`）。
    pub status: NodeStatus,
    pub position: Vec2,
    /// 对应 ZenPie 标志入口边缘的动态锚点。
    pub conduit_entry: Vec2,
    /// 从 Agent 水平接入核心入口的路由导管曲线。
    pub conduit_curve: CubicBezier2D,
    pub opacity: f64,
}

/// 投影后的 API Key 卫星（仅启用 Key）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedKeySatellite {
    pub id: String,
    pub status: NodeStatus,
    pub position: Vec2,
    /// 轨道深度因子（`sin(phase)`，`>= 0` 在行星前方，`< 0` 在行星后方）。
    pub depth: f64,
    pub orbit_period_secs: f64,
    pub phase_rad: f64,
}

/// 投影后的模型密钥池节点（I 环 36° 等距 + ≤ ±1.6° 天平动）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedPool {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    /// 是否为当前选中 Agent 正在使用的活跃密钥池（决定导管与行星视觉层级）。
    pub is_active: bool,
    pub base_longitude_rad: f64,
    pub libration_deg: f64,
    pub position: Vec2,
    /// 行星在三维轨道上的世界坐标（用于真实 3D 视角到核心的 `cosPhase` 晨昏线计算）。
    pub world_pos: Vec3,
    /// 从球心指向 ZenPie 核心的单位向量（用于绘制受光面朝向核心的明暗相位）。
    pub light_dir_to_core: Vec2,
    /// 对应 ZenPie 标志出口边缘的动态锚点。
    pub conduit_exit: Vec2,
    /// 从核心出口水平引出至模型密钥池的路由导管曲线。
    pub conduit_curve: CubicBezier2D,
    pub available_keys: usize,
    pub total_keys: usize,
    pub satellites: Vec<ProjectedKeySatellite>,
    /// 路由抵达时的瞬间微闪强度（`0.0..=1.0`，900ms 指数衰减）。
    pub glint: f64,
    pub opacity: f64,
}

/// 投影后的工具星点（II / III 环黄金角排布，随环公转）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedTool {
    pub id: String,
    pub label: String,
    pub kind: ToolKind,
    pub ring: RingId,
    pub golden_index: usize,
    pub longitude_rad: f64,
    pub position: Vec2,
    pub depth: f64,
    /// 工具被调用时的星芒强度（`0.0..=1.0`，140ms 绽放，3s 衰减）。
    pub starburst_intensity: f64,
    pub opacity: f64,
}

/// 请求路由所处的连续阶段（无分段停顿）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePhase {
    /// 从 Agent 落入核心引力井（慢 → 快）。
    InboundGravityWell,
    /// 200ms 斜穿 ZenPie 标志导管。
    CoreTraversal,
    /// 从出口射出并减速入轨至模型行星。
    OutboundToModel,
    /// 掠过模型行星，沿等角螺线飞向预测目标工具星点。
    SpiralToTool,
}

/// 发起一条真实路由事件的输入描述符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRequest {
    pub id: u64,
    pub agent_id: String,
    pub pool_id: String,
    pub tool_id: Option<String>,
    /// 状态色仅染在这条路由及其目标密钥池上。
    pub status: NodeStatus,
}

/// 投影后的在途请求光点与轨迹快照。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedRoute {
    pub id: u64,
    pub agent_id: String,
    pub pool_id: String,
    pub tool_id: Option<String>,
    pub status: NodeStatus,
    pub phase: RoutePhase,
    /// 全程归一化进度（`0.0..=1.0`）。
    pub progress: f64,
    /// 当前光点屏幕坐标。
    pub head_position: Vec2,
    /// 光点当前是否正穿过 ZenPie 核心内部（此时隐藏外露光点，由核心点云依次点亮）。
    pub head_inside_core: bool,
    /// 光点当前是否位于三维轨道前半球（用于外环螺线后半球衰减）。
    pub head_front: bool,
    /// 当前瞬时运动方向单位向量。
    pub velocity_dir: Vec2,
    /// 光点 22 段 420ms 彗尾采样点（新 → 旧）。
    pub trail: Vec<Vec2>,
    /// 对应每个彗尾采样点的可见度系数（核心内部为 `0.0`，外环后半球为 `0.5`，其余 `1.0`）。
    pub trail_vis: Vec<f64>,
    /// 若指向工具，记录发射时锁定的目标星点到达时刻预测位置。
    pub predicted_tool_intercept: Option<Vec2>,
    /// 飞向工具星点时的三维等角转移螺线折线点 `(pos, is_front)`。
    pub spiral_path: Vec<(Vec2, bool)>,
    /// 转移螺线虚线的淡入/淡出透明度（`0.0..=1.0`）。
    pub spiral_opacity: f64,
}

/// 命中区域标识（按 `docs/specs/orrery.md` §10.4：每帧记录命中区域，不依赖绘制对象）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    Agent(String),
    Pool(String),
    Tool(String),
    /// ZenPie 核心点云区域（点击可切换展开态 ↔ 操作态）。
    Core,
}

/// 单个圆形命中区域。
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    pub target: HitTarget,
    pub center: Vec2,
    pub radius_px: f64,
}

/// 完整的单帧天体仪投影快照（供 M3 GPUI `canvas()` 直接绘制）。
#[derive(Debug, Clone, PartialEq)]
pub struct OrreryFrame {
    pub viewport_width: f64,
    pub hero_height: f64,
    pub morph_m: f64,
    pub tilt_deg: f64,
    /// 核心缩放比 `k = lerp(1.0, 0.44, m)`。
    pub core_k: f64,
    /// 镜头仰角正弦 `ez = lerp(0.34, 0.05, m)`。
    pub ez: f64,
    /// 轨道倾角投影系数 `tk = lerp(0.92, 0.12, m)`。
    pub tk: f64,
    /// 操作态左侧实面右边界滑入坐标 `lerp(-132, 176, m)`（零切缝半色调基准）。
    pub plate_x: f64,
    /// 核心绕竖轴摆动角（rad，供斜向高光带使用）。
    pub core_sway_y: f64,
    pub center: Vec2,
    pub ring_base_radius: f64,
    pub core_scale_px: f64,
    pub startup_progress: f64,
    pub startup_complete: bool,
    pub labels_opacity: f64,
    pub operational_slab: OperationalSlabGeometry,
    /// 锚定西侧 Agent 列表的微弱子午弧折线（展开态呈弧线，操作态收拢为竖线并淡出）。
    pub west_meridian: Vec<Vec2>,
    pub rings: [RingSnapshot; 3],
    pub alignments: Vec<AlignmentLine>,
    pub core_points: Vec<CorePointProjected>,
    pub agents: Vec<ProjectedAgent>,
    pub pools: Vec<ProjectedPool>,
    pub tools: Vec<ProjectedTool>,
    pub routes: Vec<ProjectedRoute>,
    pub hit_regions: Vec<HitRegion>,
}

impl OrreryFrame {
    /// 用本帧记录的命中区域执行点击检测（Agent / 密钥池 / 工具星点）。
    #[must_use]
    pub fn hit_test(&self, point: Vec2) -> Option<HitTarget> {
        let mut best: Option<(f64, &HitTarget)> = None;
        for region in &self.hit_regions {
            let d = region.center.distance(point);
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
}
