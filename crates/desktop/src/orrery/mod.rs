//! 天体仪（Orrery）数学仿真引擎与游标刻度尺（Vernier Scale）物理模型。
//!
//! 本模块保持纯 Rust、零 GPUI 绘制依赖，供上层 `canvas()` 渲染器与游标刻度尺组件直接消费。

pub mod math;
pub mod spring;

pub use math::{
    ACTIVATION_TRANSITION_SECS, ALIGNMENT_THRESHOLD_DEG, ActivePoolProjection,
    ActiveSceneProjection, AgentOrreryMeta, AgentTakeoverMode, AlignmentLine,
    BACKGROUND_NOISE_MIN_PERIOD_SECS, BOW_WAVE_INTERVAL_SECS, BOW_WAVE_SPEED_MULTIPLIER,
    BaseDotGridKey, COLLAPSE_DURATION_SECS, CORE_OPERATIONAL_SCALE_RATIO, CORE_SCALE_EXPANDED_PX,
    CORE_SWAY_X_MAX_RAD, CORE_SWAY_X_PERIOD_SECS, CORE_SWAY_Y_MAX_RAD, CORE_SWAY_Y_PERIOD_SECS,
    CORE_TRAVERSAL_SECS, CachedBaseDot, CachedBaseDotGrid, CameraPose, CorePiece,
    CorePointProjected, CorePointSample, CubicBezier2D, DOT_GRID_SPACING_PX, DirectionalRipple,
    DotSize, EXPAND_DURATION_SECS, GOLDEN_ANGLE_DEG, GOLDEN_ANGLE_RAD, HALFTONE_SEAM_WIDTH_PX,
    HANDLE_SPAN_RATIO, HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX, HitRegion, HitTarget,
    KEY_SATELLITE_MAX_PERIOD_SECS, KEY_SATELLITE_MIN_PERIOD_SECS, MatrixDot, NodeStatus,
    OPERATIONAL_SLAB_WIDTH_PX, OperationalSlabGeometry, OrreryAgentInput, OrreryFrame,
    OrreryKeyInput, OrreryPalette, OrreryPoolInput, OrrerySceneInput, OrrerySimulation,
    OrreryToolInput, PHI, POOL_LIBRATION_MAX_DEG, POOL_SPACING_DEG, ProjectedAgent,
    ProjectedKeySatellite, ProjectedPool, ProjectedRoute, ProjectedTool, RING_I_BASE_DEG,
    RING_I_EPOCH_OFFSET_DEG, RING_I_II_FIRST_ALIGNMENT_SECS, RING_I_III_FIRST_ALIGNMENT_SECS,
    RING_I_INCLINATION_DEG, RING_I_PERIOD_SECS, RING_I_RADIUS_RATIO, RING_II_BASE_DEG,
    RING_II_INCLINATION_DEG, RING_II_PARTICLE_COUNT, RING_II_PERIOD_SECS, RING_II_RADIUS_RATIO,
    RING_III_BASE_DEG, RING_III_INCLINATION_DEG, RING_III_PERIOD_SECS, RING_III_RADIUS_RATIO,
    RIPPLE_BACKWARD_ENERGY, RIPPLE_FORWARD_EXPONENT, ROUTE_MODEL_EXPANDED_SECS,
    ROUTE_MODEL_OPERATIONAL_SECS, ROUTE_TOOL_SECS, RgbaColor, RingIIParticle, RingId, RingSnapshot,
    RingTick, RoutePhase, RouteRequest, RouteSample, STARBURST_BLOOM_SECS, STARBURST_DECAY_SECS,
    STARTUP_CORE_CONDENSE_SECS, STARTUP_TOTAL_SECS, TILT_EXPANDED_DEG, TILT_OPERATIONAL_DEG,
    ToolKind, Vec2, Vec3, ZenPiePointCloud, background_noise_value, camera_tilt_deg_for_morph,
    cubic_bezier_ease, detect_alignments, ease_drawer, ease_out, evaluate_logarithmic_spiral,
    golden_angle_longitude_rad, hero_height_for_morph, project_active_scene, ring_point_3d,
    shortest_angle_diff_rad, snap_to_device_pixel, spiral_delta_theta_rad, starburst_envelope,
};
pub use spring::{
    VERNIER_DEFAULT_OMEGA, VERNIER_DEFAULT_ZETA, VERNIER_MAX_SUBSTEP_SECS, VernierSpring,
    vernier_metrics,
};
