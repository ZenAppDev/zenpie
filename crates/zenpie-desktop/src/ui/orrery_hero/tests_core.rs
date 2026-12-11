//! 天体仪核心格式化、场景渲染、动画调度、setter 短路与文字缓存单元测试。

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::rc::Rc;

use gpui_kit::FontWeight;

use crate::orrery::{
    AgentTakeoverMode, CameraPose, HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX, HitTarget,
    NodeStatus, OrreryAgentInput, OrreryKeyInput, OrreryPalette, OrreryPoolInput, OrrerySceneInput,
    OrreryToolInput, RouteRequest, ToolKind, Vec2, VernierSpring,
};
use crate::theme::{apply_theme, register_fonts, zp_fonts, zp_tokens};
use crate::tokens::ThemeMode;

use super::format::{lerp_rgba, rgba_to_hsla};
use super::text::{
    CanvasTextStyle, ShapedTextCache, get_or_shape_cached, quantize_color_for_cache,
};
use super::{
    OrreryCallRecord, OrreryHeroView, compact_call_target_label, format_call_latency,
    format_tps_readout, format_ttft_readout, has_tps_reading, pose_chevron_angle_rad,
    rotated_chevron_points, should_render_west_agent_label, vernier_tip_index,
};

pub(super) fn sample_scene() -> OrrerySceneInput {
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
                    OrreryCallRecord::new("req-2", "Claude", "context7", 14, NodeStatus::Neutral)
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
fn reduced_motion_snaps_immediately_and_schedules_zero_frames(cx: &mut gpui_kit::TestAppContext) {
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
        let style_a = CanvasTextStyle {
            family: font_mono.clone(),
            family_tag: 1,
            font_size_px: 11.0,
            weight: FontWeight::MEDIUM,
            color: c.alpha(0.501),
            max_width: 0.0,
            scale_factor: 2.0,
        };
        let style_b = CanvasTextStyle {
            family: font_mono,
            family_tag: 1,
            font_size_px: 11.0,
            weight: FontWeight::MEDIUM,
            color: c.alpha(0.515),
            max_width: 0.0,
            scale_factor: 2.0,
        };
        let _ = get_or_shape_cached(&mut cache, "context7", &style_a, window);
        let _ = get_or_shape_cached(&mut cache, "context7", &style_b, window);
        assert_eq!(cache.len(), 1);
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
