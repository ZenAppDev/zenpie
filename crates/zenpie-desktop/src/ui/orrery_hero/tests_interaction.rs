//! 天体仪指针命中、节点点击、姿态切换、悬停遥测预览与调用日志行点击无头交互测试。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Bounds, MouseButton, WindowBounds, WindowOptions, point, px, size,
};

use crate::orrery::{
    AgentOrreryMeta, CameraPose, HERO_HEIGHT_EXPANDED_PX, HERO_HEIGHT_OPERATIONAL_PX, HitTarget,
    NodeStatus,
};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;

use super::tests_core::sample_scene;
use super::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};

#[gpui_kit::test]
async fn clicking_pool_agent_and_pose_toggle_fires_callbacks(cx: &mut gpui_kit::TestAppContext) {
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
async fn clicking_call_feed_row_emits_call_record_clicked_event_and_callback(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;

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
