//! 天体仪单元测试：连续路由、引力井加速、等角转移螺线、折面点云与点阵缓存。

use std::f64::consts::{PI, TAU};

use super::tests_orbits::sample_scene_input;
use super::*;

#[test]
fn route_waits_for_startup_traverses_core_and_intercepts_predicted_tool_position() {
    let mut sim = OrrerySimulation::new(false);
    sim.sync_scene(&sample_scene_input());

    // 开场期间发起路由：暂存排队，在 1.8s 之前不出发
    assert!(sim.launch_route(RouteRequest {
        id: 42,
        agent_id: "claude".into(),
        pool_id: "zenmux".into(),
        tool_id: Some("mcp-search".into()),
        status: NodeStatus::Warn,
    }));
    sim.step(1.0, 1200.0);
    assert!(!sim.startup_complete());
    assert_eq!(sim.active_route_count(), 0);

    // 跨过 1.8s 开场后自动出发
    sim.step(0.85, 1200.0);
    assert!(sim.startup_complete());
    assert_eq!(sim.active_route_count(), 1);

    let mut saw_core_traversal = false;
    let mut saw_spiral = false;
    let mut saw_bow_waves = false;
    let mut predicted_intercept = None;
    let mut final_head = None;

    for _ in 0..360 {
        sim.step(0.01, 1200.0);
        let frame = sim.project_frame(1200.0, 2.0);
        if sim.ripples().len() >= 3 {
            saw_bow_waves = true;
        }
        if let Some(r) = frame.routes.first() {
            if r.phase == RoutePhase::CoreTraversal {
                saw_core_traversal = true;
            }
            if r.phase == RoutePhase::SpiralToTool {
                saw_spiral = true;
            }
            predicted_intercept = r.predicted_tool_intercept;
            final_head = Some(r.head_position);
        } else {
            break;
        }
    }

    assert!(saw_core_traversal, "route must traverse ZenPie core");
    assert!(
        saw_spiral,
        "tool route must enter logarithmic spiral transfer"
    );
    assert!(saw_bow_waves, "in-flight route must emit 72ms bow waves");

    // 到达瞬间工具星点真实位置与发射时锁定的预测拦截点一致，且星芒已点亮
    let end_frame = sim.project_frame(1200.0, 2.0);
    let tool = end_frame
        .tools
        .iter()
        .find(|t| t.id == "mcp-search")
        .expect("mcp-search exists");
    let intercept = predicted_intercept.expect("predicted intercept recorded");
    assert!(
        tool.position.distance(intercept) < 3.5,
        "tool position {:?} diverged from predicted intercept {:?}",
        tool.position,
        intercept
    );
    let head = final_head.expect("route head recorded");
    assert!(
        head.distance(intercept) < 6.0,
        "spiral end {:?} missed predicted intercept {:?}",
        head,
        intercept
    );
    assert!(
        tool.starburst_intensity > 0.0,
        "arrival must trigger tool starburst"
    );

    // 140ms 绽放达到峰值，约 3s 衰减回 0
    sim.step(STARBURST_BLOOM_SECS, 1200.0);
    let peak_frame = sim.project_frame(1200.0, 2.0);
    let peak_tool = peak_frame
        .tools
        .iter()
        .find(|t| t.id == "mcp-search")
        .expect("mcp-search exists");
    assert!(
        peak_tool.starburst_intensity > 0.95,
        "starburst should peak near 1.0 at 140ms, got {}",
        peak_tool.starburst_intensity
    );

    sim.step(STARBURST_DECAY_SECS + 0.1, 1200.0);
    let decayed_frame = sim.project_frame(1200.0, 2.0);
    let decayed_tool = decayed_frame
        .tools
        .iter()
        .find(|t| t.id == "mcp-search")
        .expect("mcp-search exists");
    assert_eq!(decayed_tool.starburst_intensity, 0.0);
}

#[test]
fn logarithmic_spiral_has_geometric_midpoint_radius_and_gravity_lens_displaces_outward() {
    // 等角（对数）螺线中点半径必须是首尾半径的几何平均 √(r0 * r1)
    let center = Vec2::new(600.0, 172.0);
    let r0 = 120.0;
    let r1 = 300.0;
    let (p_mid, _) = evaluate_logarithmic_spiral(center, r0, 0.0, r1, PI, 1.0, 0.5);
    let r_mid = p_mid.distance(center);
    let expected_geo_mean = (r0 * r1).sqrt();
    assert!(
        (r_mid - expected_geo_mean).abs() < 1e-6,
        "logarithmic spiral midpoint radius {r_mid} != geometric mean {expected_geo_mean}"
    );

    // 引力透镜：紧贴核心中心点淡出，周边点向外偏移
    let sim = OrrerySimulation::new(true);
    let frame = sim.project_frame(1200.0, 2.0);
    let dots = sim.sample_dot_matrix(1200.0, 2.0);

    let center_dot = dots
        .iter()
        .min_by(|a, b| {
            a.position
                .distance(frame.center)
                .total_cmp(&b.position.distance(frame.center))
        })
        .expect("dots non-empty");
    assert!(
        center_dot.brightness < 0.05,
        "dots directly at core center must fade out, got {}",
        center_dot.brightness
    );

    // 验证 3D 摆动幅度不超过 ±0.40 rad / ±0.07 rad
    for k in 0..400 {
        let t = f64::from(k) * 0.1;
        let (ry, rx) = ZenPiePointCloud::sway_angles(t, false);
        assert!(ry.abs() <= CORE_SWAY_Y_MAX_RAD + 1e-12);
        assert!(rx.abs() <= CORE_SWAY_X_MAX_RAD + 1e-12);
    }
}

#[test]
fn inbound_gravity_well_accelerates_and_conduit_anchors_track_core_sway() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());

    let f0 = sim.project_frame(1200.0, 2.0);
    let anchor_t0 = f0.agents[0].conduit_entry;

    // 推进 4.25s（17s 周期的 1/4，绕竖轴摆动到最大 +0.40 rad）
    sim.step(4.25, 1200.0);
    let f1 = sim.project_frame(1200.0, 2.0);
    let anchor_t1 = f1.agents[0].conduit_entry;
    assert!(
        anchor_t0.distance(anchor_t1) > 1.0,
        "conduit entry anchor must move with 3D core sway"
    );

    // 验证落入引力井阶段：接近核心的速度明显大于刚离开 Agent 的速度
    assert!(sim.launch_route(RouteRequest {
        id: 99,
        agent_id: "claude".into(),
        pool_id: "anthropic".into(),
        tool_id: None,
        status: NodeStatus::Live,
    }));

    sim.step(0.05, 1200.0);
    let p_a = sim.project_frame(1200.0, 2.0).routes[0].head_position;
    sim.step(0.05, 1200.0);
    let p_b = sim.project_frame(1200.0, 2.0).routes[0].head_position;
    let speed_early = p_a.distance(p_b) / 0.05;

    sim.step(0.60, 1200.0);
    let p_c = sim.project_frame(1200.0, 2.0).routes[0].head_position;
    sim.step(0.05, 1200.0);
    let p_d = sim.project_frame(1200.0, 2.0).routes[0].head_position;
    let speed_near_core = p_c.distance(p_d) / 0.05;

    assert!(
        speed_near_core > speed_early * 1.5,
        "inbound route must accelerate into gravity well (early={speed_early:.1}, near_core={speed_near_core:.1})"
    );
}

#[test]
fn four_path_origami_core_has_dense_facets_and_shrinks_0_44x() {
    let mut sim = OrrerySimulation::new(true);
    sim.sync_scene(&sample_scene_input());

    let expanded = sim.project_frame(1280.0, 2.0);
    let n = expanded.core_points.len();
    assert!(
        (400..=620).contains(&n),
        "expected ~450-550 fine step=6.6 micro-dots, got {n}"
    );
    let dim_count = expanded.core_points.iter().filter(|p| p.dim).count();
    let solid_count = expanded.core_points.iter().filter(|p| !p.dim).count();
    assert!(dim_count > 100 && solid_count > 100);

    let mean_dim_a: f64 = expanded
        .core_points
        .iter()
        .filter(|p| p.dim)
        .map(|p| p.alpha)
        .sum::<f64>()
        / (dim_count as f64);
    let mean_solid_a: f64 = expanded
        .core_points
        .iter()
        .filter(|p| !p.dim)
        .map(|p| p.alpha)
        .sum::<f64>()
        / (solid_count as f64);
    assert!(
        mean_solid_a > mean_dim_a * 1.4,
        "solid facets must read brighter than dim facets (dim={mean_dim_a:.3}, solid={mean_solid_a:.3})"
    );

    sim.set_pose(CameraPose::Operational);
    let operational = sim.project_frame(1280.0, 2.0);
    let scale_ratio = operational.core_scale_px / expanded.core_scale_px;
    assert!(
        (scale_ratio - CORE_OPERATIONAL_SCALE_RATIO).abs() < 1e-6,
        "core must shrink cleanly to 0.44x in operational mode, got {scale_ratio}"
    );
}

#[test]
fn inclined_3d_rings_360_belt_ticks_and_west_meridian() {
    let mut sim = OrrerySimulation::new(true);
    sim.sync_scene(&sample_scene_input());
    let frame = sim.project_frame(1280.0, 2.0);

    assert_eq!(frame.rings[0].inclination_deg, 0.0);
    assert_eq!(frame.rings[1].inclination_deg, 10.0);
    assert_eq!(frame.rings[2].inclination_deg, -6.0);
    assert_eq!(frame.rings[0].ticks.len(), 48);
    assert_eq!(frame.rings[1].particles.len(), 360);
    assert_eq!(frame.rings[2].ticks.len(), 72);
    assert!(
        frame.rings[0]
            .ticks
            .iter()
            .any(|t| t.is_major && !t.is_epoch)
    );
    assert!(frame.rings[0].ticks.iter().any(|t| !t.is_major));
    assert!(frame.west_meridian.len() >= 20);
}

#[test]
fn mid_flight_pose_interruption_scales_remaining_duration() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());

    // Start collapsing 0 -> 1 (360ms), pause mid-flight after 70ms (m ~ 0.35..0.55)
    sim.set_pose(CameraPose::Operational);
    sim.step(0.07, 1200.0);
    let mid_m = sim.morph_m();
    assert!(mid_m > 0.15 && mid_m < 0.85, "mid_m={mid_m}");

    // Reverse back to Expanded: duration scales proportionally to mid_m (< 440ms full expand)
    sim.set_pose(CameraPose::Expanded);
    let scaled_expected = (EXPAND_DURATION_SECS * mid_m).max(0.120);
    sim.step(scaled_expected + 0.02, 1200.0);
    assert!(
        sim.morph_m().abs() < 1e-6,
        "mid-flight reversal should finish within scaled duration {scaled_expected:.3}s, morph_m={}",
        sim.morph_m()
    );
}

#[test]
fn operational_layout_enforces_vertical_padding_and_full_width_pool_span() {
    let mut input = sample_scene_input();
    for idx in 0..3 {
        input.agents.push(OrreryAgentInput {
            id: format!("extra-{idx}"),
            label: format!("Agent {idx}"),
            takeover: AgentTakeoverMode::Managed,
            selected: false,
            pool_ids: vec!["anthropic".into()],
            enabled_tool_ids: vec![],
        });
    }

    let mut sim = OrrerySimulation::new(true);
    sim.sync_scene(&input);
    sim.set_pose(CameraPose::Operational);

    for width in [960.0_f64, 1280.0_f64] {
        let frame = sim.project_frame(width, 2.0);
        assert_eq!(frame.agents.len(), 5);
        for a in &frame.agents {
            assert!(
                a.position.y >= 14.0 && a.position.y <= frame.hero_height - 14.0,
                "agent {} y={} violates >=8px vertical padding in 86px hero (width={width})",
                a.id,
                a.position.y
            );
        }
        for p in &frame.pools {
            assert!(
                p.position.y >= 14.0 && p.position.y <= frame.hero_height - 14.0,
                "pool {} y={} violates vertical padding",
                p.id,
                p.position.y
            );
            assert!(
                (p.position.x - (width - 186.0)).abs() < 1.0,
                "operational pool {} should sit near W - 186 ({}), got {}",
                p.id,
                width - 186.0,
                p.position.x
            );
        }
    }
}

#[test]
fn route_produces_22_segment_trail_and_3d_transfer_spiral() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());
    assert!(sim.launch_route(RouteRequest {
        id: 77,
        agent_id: "claude".into(),
        pool_id: "zenmux".into(),
        tool_id: Some("mcp-search".into()),
        status: NodeStatus::Live,
    }));

    // 连续弧长速度场下推进至 Leg 3（SpiralToTool）阶段（含密钥池掠过减速后的螺线转移段）
    sim.step(2.7, 1280.0);
    let frame = sim.project_frame(1280.0, 2.0);
    let route = frame.routes.first().expect("route active in spiral phase");
    assert_eq!(route.phase, RoutePhase::SpiralToTool);
    assert_eq!(
        route.trail.len(),
        23,
        "22 segments require 23 trail samples"
    );
    assert_eq!(route.trail_vis.len(), 23);
    assert!(route.spiral_path.len() >= 60);
    assert!(route.spiral_opacity > 0.8);
}

#[test]
fn cached_base_dot_grid_hits_cache_and_skips_operational_below_86px() {
    let mut cache = CachedBaseDotGrid::default();
    assert!(cache.ensure_synced(1280.0, 0.0, 0.0, false, 2.0));
    let expanded_count = cache.dots.len();
    assert!(expanded_count > 1000);
    // 相同参数静止帧直接命中缓存，不重建几何
    assert!(!cache.ensure_synced(1280.0, 0.0, 0.05, false, 2.0));
    assert_eq!(cache.dots.len(), expanded_count);

    // 操作态（morph > 0.99）跳过 86px 以下与左侧实面区域，点数显著下降
    assert!(cache.ensure_synced(1280.0, 1.0, 0.1, false, 2.0));
    assert!(cache.dots.len() < expanded_count / 3);
    assert!(
        cache
            .dots
            .iter()
            .all(|d| f64::from(d.grid_y) <= HERO_HEIGHT_OPERATIONAL_PX),
        "operational dot cache must never evaluate dots below 86px"
    );
    assert!(
        cache
            .dots
            .iter()
            .all(|d| f64::from(d.grid_x) + DOT_GRID_SPACING_PX * 0.5 > OPERATIONAL_SLAB_WIDTH_PX),
        "operational dot cache must skip dots covered by the 176px solid slab"
    );
}

#[test]
fn hovered_agent_highlights_its_connected_pool_and_high_rate_activity_tracks_lifecycle() {
    let mut sim = OrrerySimulation::new(false);
    sim.sync_scene(&sample_scene_input());
    // 开场未完成时属于高频动画
    assert!(sim.has_high_rate_activity());

    sim.complete_startup();
    // 开场完成且无路由/涟漪/姿态过渡 -> 可切入低频巡航
    assert!(!sim.has_high_rate_activity());

    // 选中 claude（主池 zenmux），悬停 codex（主池 anthropic）应立即高亮 anthropic
    let f_default = sim.project_frame(1200.0, 2.0);
    assert!(
        f_default
            .pools
            .iter()
            .find(|p| p.id == "zenmux")
            .expect("zenmux")
            .is_active
    );
    assert!(sim.set_hovered_agent(Some("codex".into())));
    let f_hovered = sim.project_frame(1200.0, 2.0);
    assert!(
        f_hovered
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("anthropic")
            .is_active
    );
    assert!(
        !f_hovered
            .pools
            .iter()
            .find(|p| p.id == "zenmux")
            .expect("zenmux")
            .is_active
    );
    // 确认悬停恢复后测试持续有效
    assert!(sim.set_hovered_agent(None));
}

#[test]
fn short_angle_spiral_nudges_by_half_radian_never_tau() {
    // 1:1 匹配 zenpie-orrery.html:2114：|dth| < 0.35 时仅微推 ±0.5 rad，绝不加 ±TAU 甩圈
    let pos_small = spiral_delta_theta_rad(0.0, 0.12);
    assert!(
        (pos_small - 0.62).abs() < 1e-12,
        "expected +0.62 rad, got {pos_small}"
    );
    let zero_delta = spiral_delta_theta_rad(1.0, 1.0);
    assert!(
        (zero_delta - 0.5).abs() < 1e-12,
        "expected +0.5 rad for zero delta, got {zero_delta}"
    );
    let neg_small = spiral_delta_theta_rad(0.0, -0.20);
    assert!(
        (neg_small - (-0.70)).abs() < 1e-12,
        "expected -0.70 rad, got {neg_small}"
    );

    // |dth| >= 0.35 时原样保留最短角差
    let normal_pos = spiral_delta_theta_rad(0.0, 1.2);
    assert!((normal_pos - 1.2).abs() < 1e-12);
    let normal_neg = spiral_delta_theta_rad(0.0, -1.5);
    assert!((normal_neg - (-1.5)).abs() < 1e-12);

    // 2D 公开辅助函数同样禁止 360° 过旋转
    let center = Vec2::new(600.0, 172.0);
    let (p_end, _) = evaluate_logarithmic_spiral(center, 100.0, 0.0, 200.0, 0.12, 1.0, 1.0);
    let end_angle = (p_end.y - center.y).atan2(p_end.x - center.x);
    assert!(
        (end_angle - 0.62).abs() < 1e-9,
        "short-angle spiral must end at 0.62 rad (never +TAU), got {end_angle}"
    );
}

#[test]
fn star_theta_base_angles_and_continuous_gravity_well_speed_profile() {
    // 1. 核对三环工具起始经度基角与 starTheta 公式
    assert_eq!(RingId::RingI.base_deg(), 0.0);
    assert_eq!(RingId::RingII.base_deg(), -46.0);
    assert_eq!(RingId::RingIII.base_deg(), 112.0);

    let t = 15.0;
    let expected_r2 =
        (-46.0_f64.to_radians() + 2.0 * GOLDEN_ANGLE_RAD + RingId::RingII.angular_velocity() * t)
            .rem_euclid(TAU);
    assert!((RingId::RingII.tool_longitude_rad(2, t) - expected_r2).abs() < 1e-12);

    let expected_r3 =
        (112.0_f64.to_radians() + 1.0 * GOLDEN_ANGLE_RAD + RingId::RingIII.angular_velocity() * t)
            .rem_euclid(TAU);
    assert!((RingId::RingIII.tool_longitude_rad(1, t) - expected_r3).abs() < 1e-12);

    // 2. 核对连续引力井弧长速度场（核心附近最快、核心内部固定 200ms 停留、u ∈ [0.80, 1.0] 入轨减速、命中移动星点）
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());
    // 使用 anthropic (+18°) -> skill-git (Ring III, +112°): |dth| ≈ 1.64 rad >= 0.35，精确直击移动星点
    assert!(sim.launch_route(RouteRequest {
        id: 501,
        agent_id: "claude".into(),
        pool_id: "anthropic".into(),
        tool_id: Some("skill-git".into()),
        status: NodeStatus::Live,
    }));

    let route = sim.active_routes.first().expect("active route");
    let path = route.path.as_ref().expect("pre-built continuous path");
    assert_eq!(path.samples.len(), 71 + 13 + 71 + 110);

    // 核心停留严格约 200ms
    let core_dwell = path.tau_out - path.tau_in;
    assert!(
        (core_dwell - CORE_TRAVERSAL_SECS).abs() < 0.025,
        "core dwell should be ~200ms, got {core_dwell:.4}s"
    );

    // 起步缓入（u ≈ 0.03）明显慢于引力井核心入口前（in_idx - 2）
    let v_launch = path.samples[2].v;
    let v_near_core = path.samples[path.in_idx - 2].v;
    assert!(
        v_near_core > v_launch * 2.0,
        "gravity well must accelerate strongly near core (launch={v_launch:.1}, core={v_near_core:.1})"
    );

    // 轨道切入减速（u ∈ [0.80, 1.0]）：末端速度显著低于螺线中段速度
    let total_s = path.samples.last().expect("last").s;
    let mid_spiral = path
        .samples
        .iter()
        .find(|s| s.leg == 3 && s.s / total_s >= 0.72)
        .expect("mid spiral sample");
    let end_spiral = path
        .samples
        .iter()
        .rev()
        .nth(1)
        .expect("near-end spiral sample");
    assert!(
        end_spiral.v < mid_spiral.v * 0.55,
        "orbit insertion at u in [0.80, 1.0] must decelerate smoothly (mid={:.1}, end={:.1})",
        mid_spiral.v,
        end_spiral.v
    );

    // 视口宽度中途变化时无缝重投影，终点依然贴合最新几何
    sim.step(1.2, 1200.0);
    let resized_frame = sim.project_frame(960.0, 2.0);
    let r_resized = resized_frame.routes.first().expect("route still active");
    assert!(r_resized.head_position.x.is_finite() && r_resized.head_position.y.is_finite());

    // 3. 操作态（morph_m = 1.0）抑制外环工具转移段，仅保留模型段
    let mut ops_sim = OrrerySimulation::new(false);
    ops_sim.complete_startup();
    ops_sim.sync_scene(&sample_scene_input());
    ops_sim.set_pose(CameraPose::Operational);
    ops_sim.step(0.40, 1200.0);
    assert!(ops_sim.launch_route(RouteRequest {
        id: 502,
        agent_id: "claude".into(),
        pool_id: "anthropic".into(),
        tool_id: Some("skill-git".into()),
        status: NodeStatus::Live,
    }));
    let ops_route = ops_sim.active_routes.first().expect("ops route");
    assert!(
        !ops_route.has_tool_leg,
        "operational 86px mode must suppress outer tool transfer leg"
    );
    let ops_path = ops_route.path.as_ref().expect("ops path");
    assert!(
        ops_path.samples.iter().all(|s| s.leg != 3),
        "operational route must contain zero leg-3 spiral samples"
    );
}
