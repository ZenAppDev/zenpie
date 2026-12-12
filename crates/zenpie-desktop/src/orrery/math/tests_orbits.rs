//! 天体仪单元测试：共振轨道、黄金角稳定性、场景过滤、镜头姿态与核心点云。

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use super::*;

pub(super) fn sample_scene_input() -> OrrerySceneInput {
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
                        id: "zm-disabled".into(),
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
            OrreryPoolInput {
                id: "unused-pool".into(),
                label: "Unused".into(),
                status: NodeStatus::Neutral,
                keys: vec![OrreryKeyInput {
                    id: "u-1".into(),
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
                label: "Git Skill".into(),
                kind: ToolKind::Skill,
            },
            OrreryToolInput {
                id: "cli-rg".into(),
                label: "ripgrep".into(),
                kind: ToolKind::Cli,
            },
            OrreryToolInput {
                id: "unused-tool".into(),
                label: "Unused MCP".into(),
                kind: ToolKind::Mcp,
            },
        ],
    }
}

#[test]
fn kepler_third_law_ratios_and_laplace_resonance_periods() {
    assert_eq!(RingId::RingI.period_secs(), 120.0);
    assert_eq!(RingId::RingII.period_secs(), 240.0);
    assert_eq!(RingId::RingIII.period_secs(), 480.0);

    // 1:2:4 拉普拉斯共振
    assert_eq!(
        RingId::RingII.period_secs() / RingId::RingI.period_secs(),
        2.0
    );
    assert_eq!(
        RingId::RingIII.period_secs() / RingId::RingI.period_secs(),
        4.0
    );

    // 开普勒第三定律：R ∝ T^(2/3) -> 1 : 1.587 : 2.520
    let r2_expected = 2.0_f64.powf(2.0 / 3.0);
    let r3_expected = 4.0_f64.powf(2.0 / 3.0);
    assert!((RingId::RingI.radius_ratio() - 1.0).abs() < 1e-12);
    assert!((RingId::RingII.radius_ratio() - r2_expected).abs() < 1e-12);
    assert!((RingId::RingIII.radius_ratio() - r3_expected).abs() < 1e-12);
    assert!((RingId::RingII.radius_ratio() - 1.587).abs() < 0.001);
    assert!((RingId::RingIII.radius_ratio() - 2.520).abs() < 0.001);

    // 与黄金比 1 : φ : φ² 相差不到 4%
    let err_r2 = ((RingId::RingII.radius_ratio() - PHI) / PHI).abs();
    let err_r3 = ((RingId::RingIII.radius_ratio() - PHI * PHI) / (PHI * PHI)).abs();
    assert!(err_r2 < 0.04, "r2 diff from phi was {err_r2}");
    assert!(err_r3 < 0.04, "r3 diff from phi^2 was {err_r3}");
}

#[test]
fn laplace_alignment_timing_240s_and_160s_and_3deg_window() {
    // HTML 原型纪元偏移：t = 0 开阔天区无合相，I–II 首次在 t = 12s 对齐（周期 240s），
    // I–III 首次在 t = 34s 对齐（周期 160s）
    assert!(
        detect_alignments(0.0).is_empty(),
        "t = 0 should start with open sky without immediate triple alignment"
    );

    // t = 12s: I 环与 II 环首次精确对齐（delta = 0°, intensity = 1.0），I 与 III 未对齐
    let at_12 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS);
    let r12_first = at_12
        .iter()
        .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingII)
        .expect("Ring I & II must align at t = 12s");
    assert!(r12_first.delta_deg < 1e-6);
    assert!((r12_first.intensity - 1.0).abs() < 1e-6);
    assert!(
        !at_12
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII),
        "Ring I & III must not align at t = 12s"
    );

    // t = 34s: I 环与 III 环首次精确对齐（delta = 0°, intensity = 1.0），I 与 II 未对齐
    let at_34 = detect_alignments(RING_I_III_FIRST_ALIGNMENT_SECS);
    let r13_first = at_34
        .iter()
        .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII)
        .expect("Ring I & III must align at t = 34s");
    assert!(r13_first.delta_deg < 1e-6);
    assert!((r13_first.intensity - 1.0).abs() < 1e-6);
    assert!(
        !at_34
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
        "Ring I & II must not align at t = 34s"
    );

    // t = 34 + 160 = 194s: I 环与 III 环按 160s 周期再次精确对齐
    let at_194 = detect_alignments(RING_I_III_FIRST_ALIGNMENT_SECS + 160.0);
    assert!(
        at_194
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII && l.delta_deg < 1e-6),
        "Ring I & III must align again at t = 194s (160s period), got {at_194:?}"
    );
    assert!(
        !at_194
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
        "Ring I & II must not align at t = 194s"
    );

    // t = 12 + 240 = 252s: I 环与 II 环按 240s 周期再次精确对齐
    let at_252 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 240.0);
    assert!(
        at_252
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII && l.delta_deg < 1e-6),
        "Ring I & II must align again at t = 252s (240s period), got {at_252:?}"
    );
    assert!(
        !at_252
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII),
        "Ring I & III must not align at t = 252s"
    );

    // 3° 窗口边界验证：I 与 II 相对角速度为 360°/240s = 1.5°/s
    // t = 12 + 1.0s => delta = 1.5°（可见，亮度 0.25）
    let at_13 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 1.0);
    let near = at_13
        .iter()
        .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingII)
        .expect("Ring I & II must be aligned within 1.5 deg");
    assert!((near.delta_deg - 1.5).abs() < 1e-6);
    assert!(near.intensity > 0.0 && near.intensity < 1.0);

    // t = 12 + 2.5s => delta = 3.75° > 3°（消失）
    let at_14_5 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 2.5);
    assert!(
        !at_14_5
            .iter()
            .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
        "alignment must disappear beyond 3 deg"
    );
}

#[test]
fn golden_angle_stability_adding_tool_never_shifts_earlier_tools() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    let mut input = sample_scene_input();
    sim.sync_scene(&input);

    let before = sim.project_frame(1200.0, 2.0);
    let initial_positions: HashMap<String, (usize, f64, Vec2)> = before
        .tools
        .iter()
        .map(|t| (t.id.clone(), (t.golden_index, t.longitude_rad, t.position)))
        .collect();

    // 在同一时刻新增一个 MCP 工具和一个 Skill 工具
    input.tools.push(OrreryToolInput {
        id: "mcp-new".into(),
        label: "New MCP".into(),
        kind: ToolKind::Mcp,
    });
    input.tools.push(OrreryToolInput {
        id: "skill-new".into(),
        label: "New Skill".into(),
        kind: ToolKind::Skill,
    });
    input.agents[0].enabled_tool_ids.push("mcp-new".into());
    input.agents[0].enabled_tool_ids.push("skill-new".into());
    sim.sync_scene(&input);

    let after = sim.project_frame(1200.0, 2.0);
    for (id, (old_idx, old_lon, old_pos)) in &initial_positions {
        let tool = after
            .tools
            .iter()
            .find(|t| &t.id == id)
            .expect("existing tool must remain present");
        assert_eq!(tool.golden_index, *old_idx);
        assert!((tool.longitude_rad - *old_lon).abs() < 1e-12);
        assert!(tool.position.distance(*old_pos) < 1e-12);
    }

    // 新工具与已有同环工具相差正好一个黄金角 137.507764°
    let first_r2 = after
        .tools
        .iter()
        .find(|t| t.id == "mcp-search")
        .expect("mcp-search exists");
    let second_r2 = after
        .tools
        .iter()
        .find(|t| t.id == "mcp-new")
        .expect("mcp-new exists");
    let step_deg = (second_r2.longitude_rad - first_r2.longitude_rad)
        .rem_euclid(TAU)
        .to_degrees();
    assert!(
        (step_deg - GOLDEN_ANGLE_DEG).abs() < 1e-6,
        "expected golden angle step {GOLDEN_ANGLE_DEG}, got {step_deg}"
    );
}

#[test]
fn active_only_filtering_and_disabled_key_exclusion() {
    let input = sample_scene_input();
    let active = project_active_scene(&input);

    // Unmanaged Zed 被过滤
    let agent_ids: Vec<&str> = active.agents.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(agent_ids, vec!["claude", "codex"]);

    // 仅被 unmanaged Zed 使用的 unused-pool 被过滤
    let pool_ids: Vec<&str> = active.pools.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pool_ids, vec!["zenmux", "anthropic"]);

    // 停用 Key 不进入卫星列表；available_keys 仅统计健康可用 Key（排除停用与 429 限流），
    // 与工作台路由条及模型页口径保持一致（1/3），同时 429 卫星仍留轨以 warn 色标出
    let zenmux = active
        .pools
        .iter()
        .find(|p| p.id == "zenmux")
        .expect("zenmux active");
    assert_eq!(zenmux.available_keys, 1);
    assert_eq!(zenmux.total_keys, 3);
    assert_eq!(zenmux.satellite_keys.len(), 2);
    assert!(zenmux.satellite_keys.iter().all(|k| k.id != "zm-disabled"));

    // 未被已接管 Agent 启用的 unused-tool 被过滤
    let tool_ids: Vec<&str> = active.tools.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(tool_ids, vec!["mcp-search", "skill-git", "cli-rg"]);
}

#[test]
fn smooth_300ms_activation_fade_and_repositioning() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    let mut input = sample_scene_input();
    sim.sync_scene(&input);

    // 停用 codex（切回 Unmanaged），应在 300ms 内平滑淡出，而非瞬间消失
    input.agents[1].takeover = AgentTakeoverMode::Unmanaged;
    sim.sync_scene(&input);

    sim.step(0.15, 1200.0);
    let mid = sim.project_frame(1200.0, 2.0);
    let codex_mid = mid
        .agents
        .iter()
        .find(|a| a.id == "codex")
        .expect("codex should still be fading out at 150ms");
    assert!(
        (0.3..=0.7).contains(&codex_mid.opacity),
        "expected ~0.5 opacity at 150ms, got {}",
        codex_mid.opacity
    );

    sim.step(0.20, 1200.0);
    let done = sim.project_frame(1200.0, 2.0);
    assert!(
        done.agents.iter().all(|a| a.id != "codex"),
        "codex must be pruned after 350ms"
    );
}

#[test]
fn clickable_agents_do_not_drift_and_pools_only_librate_within_1_6_deg() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());

    let f0 = sim.project_frame(1200.0, 2.0);
    let agent_p0 = f0.agents[0].position;

    for _ in 0..200 {
        sim.step(0.1, 1200.0);
        let f = sim.project_frame(1200.0, 2.0);
        // Agent 位置严格不动
        assert!(
            f.agents[0].position.distance(agent_p0) < 1e-9,
            "agent drifted over time!"
        );
        // 模型密钥池天平动严格 <= ±1.6°
        for pool in &f.pools {
            assert!(
                pool.libration_deg.abs() <= POOL_LIBRATION_MAX_DEG + 1e-9,
                "pool libration exceeded 1.6 deg: {}",
                pool.libration_deg
            );
            for sat in &pool.satellites {
                assert!(
                    (KEY_SATELLITE_MIN_PERIOD_SECS..=KEY_SATELLITE_MAX_PERIOD_SECS)
                        .contains(&sat.orbit_period_secs),
                    "satellite period {} out of 11..=19s",
                    sat.orbit_period_secs
                );
            }
        }
    }
}

#[test]
fn directional_ripple_anisotropy_forward_vs_6_percent_backward() {
    let forward = DirectionalRipple::directional_gain(1.0);
    let side = DirectionalRipple::directional_gain(0.0);
    let backward = DirectionalRipple::directional_gain(-1.0);
    let angle_45 = DirectionalRipple::directional_gain((PI / 4.0).cos());

    assert!((forward - 1.0).abs() < 1e-9);
    assert!((side - 0.06).abs() < 1e-9);
    assert!((backward - 0.06).abs() < 1e-9);

    // cos² 到 cos³ 区间检查
    let cos2 = (PI / 4.0).cos().powi(2);
    let cos3 = (PI / 4.0).cos().powi(3);
    let expected_low = 0.06 + 0.94 * cos3;
    let expected_high = 0.06 + 0.94 * cos2;
    assert!(
        (expected_low..=expected_high).contains(&angle_45),
        "45-deg gain {angle_45} outside cos^3..cos^2 band [{expected_low}, {expected_high}]"
    );

    // 空间采样验证：波前正前方能量远大于正后方（比值 ≈ 1 / 0.06 ≈ 16.67×）
    let ripple = DirectionalRipple {
        origin: Vec2::new(500.0, 170.0),
        direction: Vec2::new(1.0, 0.0),
        age_secs: 0.25,
        lifetime_secs: 1.0,
        speed_px_per_sec: 200.0, // front_r = 50px
        amplitude: 1.0,
        width_px: 15.0,
        has_back_rebound: false,
        status: NodeStatus::Live,
    };
    let (_, e_front) = ripple.sample_at(Vec2::new(550.0, 170.0));
    let (_, e_back) = ripple.sample_at(Vec2::new(450.0, 170.0));
    assert!(e_front > 0.5);
    assert!(((e_back / e_front) - 0.06).abs() < 1e-6);
}

#[test]
fn dual_camera_pose_transitions_and_halftone_slab_dimensions() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());

    assert_eq!(sim.hero_height(), 344.0);
    sim.set_pose(CameraPose::Operational);

    // 180ms（360ms 收起的中点），ease-drawer 进度应明显超过 0.5（快速起步平缓落位）
    sim.step(0.18, 1200.0);
    assert!(sim.morph_m() > 0.65 && sim.morph_m() < 1.0);

    // 完整 360ms 后精确到达操作态（86px）
    sim.step(0.20, 1200.0);
    assert!((sim.morph_m() - 1.0).abs() < 1e-9);
    assert!((sim.hero_height() - 86.0).abs() < 1e-9);

    let frame = sim.project_frame(1200.0, 2.0);
    assert_eq!(frame.operational_slab.solid_width_px, 176.0);
    assert_eq!(frame.operational_slab.halftone_seam_width_px, 132.0);
    assert!((frame.operational_slab.condensation - 1.0).abs() < 1e-9);

    // 点阵半色调过渡带验证：x <= 176 为实面覆盖 1.0，176..308 单调递减，>308 为 0.0
    let dots = sim.sample_dot_matrix(1200.0, 2.0);
    let solid_dot = dots
        .iter()
        .find(|d| d.position.x < 100.0)
        .expect("dot inside solid slab");
    let seam_dot = dots
        .iter()
        .find(|d| d.position.x > 220.0 && d.position.x < 260.0)
        .expect("dot inside halftone seam");
    let cosmos_dot = dots
        .iter()
        .find(|d| d.position.x > 400.0)
        .expect("dot in open cosmos");
    assert!((solid_dot.halftone_coverage - 1.0).abs() < 1e-6);
    assert!(seam_dot.halftone_coverage > 0.1 && seam_dot.halftone_coverage < 0.9);
    assert_eq!(cosmos_dot.halftone_coverage, 0.0);
    assert!(
        matches!(
            cosmos_dot.size,
            DotSize::Px1 | DotSize::Px1_5 | DotSize::Px2
        ),
        "cosmos dot must be 1 / 1.5 / 2 px"
    );

    // 展开需 440ms
    sim.set_pose(CameraPose::Expanded);
    sim.step(0.36, 1200.0);
    assert!(sim.morph_m() > 0.0, "expand takes 440ms, not 360ms");
    sim.step(0.10, 1200.0);
    assert!((sim.morph_m() - 0.0).abs() < 1e-9);
    assert!((sim.hero_height() - 344.0).abs() < 1e-9);
}

#[test]
fn reduced_motion_freezes_orbits_noise_and_snaps_pose_instantly() {
    let mut sim = OrrerySimulation::new(true);
    sim.sync_scene(&sample_scene_input());

    // 直接处于开场完成态
    assert!(sim.startup_complete());

    let f0 = sim.project_frame(1200.0, 2.0);
    let dots0 = sim.sample_dot_matrix(1200.0, 2.0);

    // 推进 15 秒，公转、点云摆动与背景噪声完全静止
    for _ in 0..150 {
        sim.step(0.1, 1200.0);
    }
    assert_eq!(sim.orbit_time_secs(), 0.0);

    let f1 = sim.project_frame(1200.0, 2.0);
    let dots1 = sim.sample_dot_matrix(1200.0, 2.0);
    assert_eq!(
        f0.rings[0].epoch_longitude_rad,
        f1.rings[0].epoch_longitude_rad
    );
    assert_eq!(f0.core_points, f1.core_points);
    assert_eq!(dots0, dots1);

    // 不自动发出路由
    assert!(!sim.launch_route(RouteRequest {
        id: 1,
        agent_id: "claude".into(),
        pool_id: "zenmux".into(),
        tool_id: None,
        status: NodeStatus::Live,
    }));
    assert_eq!(sim.active_route_count(), 0);

    // 姿态切换瞬间完成（0ms）
    sim.set_pose(CameraPose::Operational);
    assert_eq!(sim.morph_m(), 1.0);
    assert_eq!(sim.hero_height(), 86.0);
    sim.set_pose(CameraPose::Expanded);
    assert_eq!(sim.morph_m(), 0.0);
    assert_eq!(sim.hero_height(), 344.0);
}

#[test]
fn zenpie_core_point_cloud_and_hit_testing() {
    let mut sim = OrrerySimulation::new(false);
    sim.complete_startup();
    sim.sync_scene(&sample_scene_input());

    let frame = sim.project_frame(1200.0, 2.0);
    assert!(
        frame.core_points.len() >= 100,
        "expected dense ZenPie point cloud, got {}",
        frame.core_points.len()
    );

    let first_pool = &frame.pools[0];
    let hit = frame.hit_test(first_pool.position);
    assert_eq!(hit, Some(HitTarget::Pool(first_pool.id.clone())));

    let first_agent = &frame.agents[0];
    let hit_agent = frame.hit_test(first_agent.position);
    assert_eq!(hit_agent, Some(HitTarget::Agent(first_agent.id.clone())));
}

fn assert_rgba_near(name: &str, actual: RgbaColor, expected: RgbaColor) {
    let eps = 1e-4;
    assert!(
        (actual.r - expected.r).abs() < eps
            && (actual.g - expected.g).abs() < eps
            && (actual.b - expected.b).abs() < eps
            && (actual.a - expected.a).abs() < eps,
        "{name}: expected {expected:?}, got {actual:?}"
    );
}

#[test]
fn orrery_palette_light_and_dark_rgba_contracts() {
    let light = OrreryPalette::light();
    assert_rgba_near(
        "light.grid_dot",
        light.grid_dot,
        RgbaColor::new(0.0, 0.0, 0.0, 0.085),
    );
    assert_rgba_near(
        "light.ring_back",
        light.ring_back,
        RgbaColor::new(0.0, 0.0, 0.0, 0.055),
    );
    assert_rgba_near(
        "light.ring_mid",
        light.ring_mid,
        RgbaColor::new(0.0, 0.0, 0.0, 0.13),
    );
    assert_rgba_near(
        "light.ring_front",
        light.ring_front,
        RgbaColor::new(0.0, 0.0, 0.0, 0.28),
    );
    assert_rgba_near(
        "light.ring_spec",
        light.ring_spec,
        RgbaColor::new(0.0, 0.0, 0.0, 0.36),
    );
    assert_rgba_near(
        "light.star",
        light.star,
        RgbaColor::from_rgb_u8(0x2F, 0x9E, 0x82, 1.0),
    );
    assert_rgba_near(
        "light.backdrop_center",
        light.backdrop_center,
        RgbaColor::from_rgb_u8(0xFF, 0xFF, 0xFF, 1.0),
    );
    assert_rgba_near(
        "light.backdrop_mid",
        light.backdrop_mid,
        RgbaColor::from_rgb_u8(0xF5, 0xF5, 0xF6, 1.0),
    );
    assert_eq!(light.backdrop_mid_stop, 0.54);
    assert_rgba_near(
        "light.backdrop_edge",
        light.backdrop_edge,
        RgbaColor::from_rgb_u8(0xEC, 0xEC, 0xEE, 1.0),
    );
    assert_eq!(light.backdrop_ellipse_width_ratio, 0.64);
    assert_eq!(light.backdrop_ellipse_height_ratio, 0.95);
    assert_eq!(light.backdrop_center_x_ratio, 0.54);
    assert_eq!(
        light.sample_backdrop_rgb_u8_uv(0.54, 0.50),
        [0xFF, 0xFF, 0xFF]
    );
    assert_eq!(
        light.sample_backdrop_rgb_u8_uv(0.0, 0.0),
        [0xEC, 0xEC, 0xEE]
    );

    let dark = OrreryPalette::dark();
    assert_rgba_near(
        "dark.grid_dot",
        dark.grid_dot,
        RgbaColor::new(1.0, 1.0, 1.0, 0.075),
    );
    assert_rgba_near(
        "dark.ring_back",
        dark.ring_back,
        RgbaColor::new(1.0, 1.0, 1.0, 0.06),
    );
    assert_rgba_near(
        "dark.ring_mid",
        dark.ring_mid,
        RgbaColor::new(1.0, 1.0, 1.0, 0.14),
    );
    assert_rgba_near(
        "dark.ring_front",
        dark.ring_front,
        RgbaColor::new(1.0, 1.0, 1.0, 0.32),
    );
    assert_rgba_near(
        "dark.ring_spec",
        dark.ring_spec,
        RgbaColor::new(1.0, 1.0, 1.0, 0.44),
    );
    assert_rgba_near(
        "dark.star",
        dark.star,
        RgbaColor::from_rgb_u8(0x7C, 0xE3, 0xC6, 1.0),
    );
    assert_rgba_near(
        "dark.backdrop_center",
        dark.backdrop_center,
        RgbaColor::from_rgb_u8(0x14, 0x14, 0x18, 1.0),
    );
    assert_rgba_near(
        "dark.backdrop_mid",
        dark.backdrop_mid,
        RgbaColor::from_rgb_u8(0x07, 0x07, 0x09, 1.0),
    );
    assert_eq!(dark.backdrop_mid_stop, 0.52);
    assert_rgba_near(
        "dark.backdrop_edge",
        dark.backdrop_edge,
        RgbaColor::from_rgb_u8(0x02, 0x02, 0x03, 1.0),
    );
    assert_eq!(dark.backdrop_ellipse_width_ratio, 0.64);
    assert_eq!(dark.backdrop_ellipse_height_ratio, 0.95);
    assert_eq!(dark.backdrop_center_x_ratio, 0.54);
    assert_eq!(
        dark.sample_backdrop_rgb_u8_uv(0.54, 0.50),
        [0x14, 0x14, 0x18]
    );
    assert_eq!(dark.sample_backdrop_rgb_u8_uv(0.0, 0.0), [0x02, 0x02, 0x03]);
}
