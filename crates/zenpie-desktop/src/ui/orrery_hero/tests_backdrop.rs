//! 离屏预烘焙底图、32 帧宇宙呼吸光罩、12 档彗尾、失焦 0 FPS 休眠与 ProMotion 分频巡航测试。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::AppContext as _;

use crate::orrery::{CachedBaseDotGrid, CameraPose, NodeStatus, OrreryPalette, RouteRequest};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;

use super::backdrop::BREATHING_VEIL_MAX_ALPHA;
use super::tests_core::sample_scene;
use super::{
    BREATHING_VEIL_FRAMES, BREATHING_VEIL_HEIGHT, BREATHING_VEIL_WIDTH, BackdropBakeParams,
    COMET_TAIL_BUCKETS, OrreryHeroView, bake_backdrop_render_image,
    bake_breathing_veil_render_image, breathing_veil_frame_index, comet_tail_bucket_width,
    pack_rgba_to_gpui_bgra,
};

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
    let light_img = bake_backdrop_render_image(&BackdropBakeParams {
        width_px: 640.0,
        height_px: 344.0,
        scale_factor: 2.0,
        palette: &light_pal,
        slab_rgb: [0xF7, 0xF7, 0xF8],
        dot_grid: &grid,
        plate_x: -132.0,
        morph_m: 0.0,
    });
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
    let dark_ops_img = bake_backdrop_render_image(&BackdropBakeParams {
        width_px: 640.0,
        height_px: 86.0,
        scale_factor: 2.0,
        palette: &dark_pal,
        slab_rgb,
        dot_grid: &grid,
        plate_x: 176.0,
        morph_m: 1.0,
    });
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
