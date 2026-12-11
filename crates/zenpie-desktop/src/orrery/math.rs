//! 天体仪（Orrery）纯 Rust 数学仿真与几何引擎。
//!
//! 严格按照 `docs/specs/orrery.md` 与 `DESIGN.md` 实现，不依赖任何 GPUI 绘制 API，
//! 供渲染层（`canvas()`）按帧投影并直接消费：
//!
//! - **1:2:4 拉普拉斯共振**（`120s / 240s / 480s`）与开普勒第三定律半径比（`1 : 1.587 : 2.520`）
//! - **纪元刻度对齐检测**（3° 内出现，0° 最亮；I/II 每 240s 对齐，I/III 每 160s 对齐）
//! - **黄金角排布**（`137.507764°`）：II 环粒子带与 II/III 环工具星点，新增对象永不移动已有对象
//! - **仅显示激活对象**：未接管 Agent、未被使用的密钥池/工具不进入场景；停用 Key 仅计入 `可用/总数`
//! - **可点击对象不漂移**：Agent 固定在西侧子午弧，模型密钥池在 I 环 36° 等距处仅作 ≤ ±1.6° 天平动
//! - **ZenPie 点云核心**：直接由品牌 SVG 路径采样，含三维摆动（±0.40 rad/17s、±0.07 rad/29s）与动态导管出入口锚点
//! - **连续请求路由与有向点阵涟漪**：引力井加速、200ms 斜穿核心、减速入轨、等角螺线预测拦截；
//!   10px 网格点阵、设备像素吸附、1/1.5/2px 三档方点、`cos²..cos³` 前向能量与 6% 背后余波、72ms 1.3× 弓形波、引力透镜与 >20s 背景噪声
//! - **双镜头姿态与开场凝聚**：展开（344px, 20°）↔ 操作（86px, 赤道平视 + 176px 实面 + 132px 半色调过渡带），
//!   `ease-drawer`（收起 360ms / 展开 440ms），1.8s 一次性开场，完整 `reduced_motion` 静止/直切支持

mod constants;
mod dot_grid;
mod frame;
mod point_cloud;
mod primitives;
mod projection;
mod rings;
mod routing;
mod scene;
mod simulation;
mod simulation_routes;

#[cfg(test)]
mod tests_orbits;
#[cfg(test)]
mod tests_routes;

pub use constants::{
    ACTIVATION_TRANSITION_SECS, ALIGNMENT_THRESHOLD_DEG, BACKGROUND_NOISE_MIN_PERIOD_SECS,
    BOW_WAVE_INTERVAL_SECS, BOW_WAVE_SPEED_MULTIPLIER, COLLAPSE_DURATION_SECS,
    CORE_OPERATIONAL_SCALE_RATIO, CORE_SCALE_EXPANDED_PX, CORE_SWAY_X_MAX_RAD,
    CORE_SWAY_X_PERIOD_SECS, CORE_SWAY_Y_MAX_RAD, CORE_SWAY_Y_PERIOD_SECS, CORE_TRAVERSAL_SECS,
    DOT_GRID_SPACING_PX, EXPAND_DURATION_SECS, GOLDEN_ANGLE_DEG, GOLDEN_ANGLE_RAD,
    HALFTONE_SEAM_WIDTH_PX, HANDLE_SPAN_RATIO, HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX,
    KEY_SATELLITE_MAX_PERIOD_SECS, KEY_SATELLITE_MIN_PERIOD_SECS, OPERATIONAL_SLAB_WIDTH_PX,
    OrreryPalette, PHI, POOL_LIBRATION_MAX_DEG, POOL_SPACING_DEG, RING_I_BASE_DEG,
    RING_I_EPOCH_OFFSET_DEG, RING_I_II_FIRST_ALIGNMENT_SECS, RING_I_III_FIRST_ALIGNMENT_SECS,
    RING_I_INCLINATION_DEG, RING_I_PERIOD_SECS, RING_I_RADIUS_RATIO, RING_II_BASE_DEG,
    RING_II_INCLINATION_DEG, RING_II_PARTICLE_COUNT, RING_II_PERIOD_SECS, RING_II_RADIUS_RATIO,
    RING_III_BASE_DEG, RING_III_INCLINATION_DEG, RING_III_PERIOD_SECS, RING_III_RADIUS_RATIO,
    RIPPLE_BACKWARD_ENERGY, RIPPLE_FORWARD_EXPONENT, ROUTE_MODEL_EXPANDED_SECS,
    ROUTE_MODEL_OPERATIONAL_SECS, ROUTE_TOOL_SECS, RgbaColor, STARBURST_BLOOM_SECS,
    STARBURST_DECAY_SECS, STARTUP_CORE_CONDENSE_SECS, STARTUP_TOTAL_SECS, TILT_EXPANDED_DEG,
    TILT_OPERATIONAL_DEG,
};
pub use dot_grid::{BaseDotGridKey, CachedBaseDot, CachedBaseDotGrid};
pub use frame::{
    CameraPose, DotSize, HitRegion, HitTarget, MatrixDot, OperationalSlabGeometry, OrreryFrame,
    ProjectedAgent, ProjectedKeySatellite, ProjectedPool, ProjectedRoute, ProjectedTool,
    RoutePhase, RouteRequest, camera_tilt_deg_for_morph, hero_height_for_morph,
};
pub use point_cloud::{CorePiece, CorePointProjected, CorePointSample, ZenPiePointCloud};
pub use primitives::{
    CubicBezier2D, Vec2, Vec3, background_noise_value, cubic_bezier_ease, ease_drawer, ease_out,
    shortest_angle_diff_rad, snap_to_device_pixel, starburst_envelope,
};
pub use rings::{
    AlignmentLine, RingIIParticle, RingId, RingSnapshot, RingTick, detect_alignments,
    golden_angle_longitude_rad, ring_point_3d,
};
pub use routing::{
    DirectionalRipple, RouteSample, evaluate_logarithmic_spiral, spiral_delta_theta_rad,
};
pub use scene::{
    ActivePoolProjection, ActiveSceneProjection, AgentOrreryMeta, AgentTakeoverMode, NodeStatus,
    OrreryAgentInput, OrreryKeyInput, OrreryPoolInput, OrrerySceneInput, OrreryToolInput, ToolKind,
    project_active_scene,
};
pub use simulation::OrrerySimulation;
